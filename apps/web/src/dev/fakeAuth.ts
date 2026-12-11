/*
 * Fake owner setup, devices, passkeys, recovery codes, host configuration and
 * bring-your-own OAuth. Dev/test only. Every code and identifier here is
 * fabricated. Passkey "verification" checks what a browser actually produced
 * (client data type, challenge and origin) but does no cryptography.
 */
import type {
  HostConfig,
  OAuthAuthorization,
  Passkey,
  PasskeyChallenge,
  RecoveryCodes,
  RecoveryStatus,
  ServerMeta,
} from '@offtray/contracts';
import { HttpError } from './fakeDb';

/** What the server shows on its console (or in setup-code.txt); tests read it from `window.__FAKE_API__`. */
export const FAKE_SETUP_CODE = 'H4RT-9QXW-2MPL';
/** Recovery codes the signed-out scenarios start with. */
export const FAKE_RECOVERY_CODES = [
  'R7KD2-M4QXT',
  'B9WFN-3HJ6P',
  'C2TQV-8LZRM',
  'D5XGK-1NWPS',
  'E8HMT-6QBJV',
  'F3PZW-9RKDC',
  'G6NVL-2XTHQ',
  'J1QRS-7MWBF',
];

const ALPHABET = '0123456789ABCDEFGHJKMNPQRSTVWXYZ';
const norm = (s: string) => s.replace(/[\s\-‐-―_.]+/g, '').toUpperCase();

function randomCode(groups: number, size: number): string {
  const bytes = crypto.getRandomValues(new Uint8Array(groups * size));
  const chars = [...bytes].map((b) => ALPHABET[b % ALPHABET.length]).join('');
  const out: string[] = [];
  for (let i = 0; i < groups; i += 1) out.push(chars.slice(i * size, (i + 1) * size));
  return out.join('-');
}

function b64url(bytes: Uint8Array): string {
  let s = '';
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

function fromB64url(v: string): string {
  const b = v.replace(/-/g, '+').replace(/_/g, '/');
  return atob(b + '='.repeat((4 - (b.length % 4)) % 4));
}

const randomId = (n = 16) => b64url(crypto.getRandomValues(new Uint8Array(n)));

export interface FakeAuthOptions {
  mode: ServerMeta['mode'];
  setup: ServerMeta['setup'];
  /** Passkeys registered at start. */
  passkeys: number;
  /** Recovery codes exist at start. */
  recovery: boolean;
  /** Lockout length after too many wrong codes. */
  lockoutSeconds: number;
  /** Pairing code lifetime. */
  pairingSeconds: number;
  /** OAuth authorizations complete after this many polls. */
  oauthPolls: number;
}

interface Challenge {
  challenge: string;
  type: 'webauthn.create' | 'webauthn.get';
  expiresAt: number;
}

const MAX_ATTEMPTS = 5;

export class FakeAuth {
  /** The fake runs inside the same build as the UI: the same release unless a test changes it. */
  serverVersion: string = __APP_VERSION__;
  mode: ServerMeta['mode'];
  setup: ServerMeta['setup'];
  passkeys: Passkey[] = [];
  recovery: { codes: Set<string>; generatedAt: string | null } = {
    codes: new Set(),
    generatedAt: null,
  };
  pairing = new Map<string, number>();
  challenges = new Map<string, Challenge>();
  host: HostConfig;
  oauth = new Map<string, OAuthAuthorization & { polls: number; clientId: string }>();
  failures = 0;
  lockedUntil = 0;
  /** Set by the test harness when the oauth state should be decided explicitly. */
  oauthOverride: OAuthAuthorization['status'] | null = null;
  /** The mailbox an OAuth sign-in completes as (tests sign in as another one). */
  oauthEmail = 'sam.rivera@example.com';

  constructor(
    private readonly now: () => number,
    private readonly opts: FakeAuthOptions,
  ) {
    this.mode = opts.mode;
    this.setup = opts.setup;
    const t = now();
    for (let i = 0; i < opts.passkeys; i += 1) {
      this.passkeys.push({
        id: `pk_seed_${i}`,
        name: i === 0 ? 'Passkey on Mac' : `Passkey ${i + 1}`,
        createdAt: new Date(t - (40 - i) * 86_400_000).toISOString(),
        lastUsedAt: new Date(t - 3 * 86_400_000).toISOString(),
      });
    }
    if (opts.recovery) {
      this.recovery = {
        codes: new Set(FAKE_RECOVERY_CODES.map(norm)),
        generatedAt: new Date(t - 40 * 86_400_000).toISOString(),
      };
    }
    this.host = {
      origins: [],
      relyingPartyId: null,
      listen: {
        loopbackOnly: true,
        port: Number(window.location.port) || 4317,
        tls: 'none',
      },
    };
  }

  /* ------------------------------------------------------------- meta */

  /** Passkeys can work at this address: secure context and a domain name. */
  passkeysWorkHere(): boolean {
    const h = window.location.hostname;
    return window.isSecureContext && !/^[\d.]+$/.test(h) && !h.includes(':');
  }

  meta(): ServerMeta {
    return {
      product: 'offtray',
      apiVersion: 'v1',
      serverVersion: this.serverVersion,
      mode: this.mode,
      setup: this.setup,
      auth: {
        passkeys: this.passkeysWorkHere() && this.passkeys.length > 0,
        passkeysAvailable: this.passkeysWorkHere(),
        enrollmentCode: true,
        recoveryCode: this.recovery.codes.size > 0,
      },
    };
  }

  /* ------------------------------------------------------- rate limits */

  private guard(): void {
    const t = this.now();
    if (this.lockedUntil > t) {
      throw new HttpError(
        429,
        'rate_limited',
        'Too many attempts. Wait before trying again.',
        Math.ceil((this.lockedUntil - t) / 1000),
      );
    }
  }

  private fail(message: string): never {
    this.failures += 1;
    if (this.failures >= MAX_ATTEMPTS) {
      this.failures = 0;
      this.lockedUntil = this.now() + this.opts.lockoutSeconds * 1000;
      throw new HttpError(
        429,
        'rate_limited',
        'Too many attempts. Wait before trying again.',
        this.opts.lockoutSeconds,
      );
    }
    throw new HttpError(401, 'unauthenticated', message);
  }

  /* --------------------------------------------------------- enrolment */

  /** Returns the kind of session to create, or throws. */
  async enroll(
    code: string,
    peer?: (code: string) => Promise<boolean>,
  ): Promise<'owner' | 'paired'> {
    this.guard();
    const c = norm(code);
    if (this.setup === 'needs_owner') {
      if (c !== norm(FAKE_SETUP_CODE)) this.fail('That setup code is not valid.');
      this.setup = 'ready';
      this.failures = 0;
      return 'owner';
    }
    if (this.redeemPairing(c)) return 'paired';
    if (peer && (await peer(c))) {
      this.failures = 0;
      return 'paired';
    }
    this.fail('That pairing code is not valid or has expired.');
  }

  redeemPairing(code: string): boolean {
    const c = norm(code);
    const exp = this.pairing.get(c);
    if (exp === undefined || exp < this.now()) return false;
    this.pairing.delete(c);
    this.failures = 0;
    return true;
  }

  createPairingCode(): { code: string; expiresAt: string } {
    const code = randomCode(3, 4);
    const expiresAt = this.now() + this.opts.pairingSeconds * 1000;
    this.pairing.set(norm(code), expiresAt);
    return { code, expiresAt: new Date(expiresAt).toISOString() };
  }

  cancelPairingCodes(): void {
    this.pairing.clear();
  }

  oauthRedirectUri(): string {
    return `http://127.0.0.1:${this.host.listen.port}/api/v1/oauth/callback`;
  }

  recoverySignIn(code: string): void {
    this.guard();
    const c = norm(code);
    if (!this.recovery.codes.has(c))
      this.fail('That recovery code is not valid or was already used.');
    this.recovery.codes.delete(c);
    this.failures = 0;
  }

  recoveryStatus(): RecoveryStatus {
    return { remaining: this.recovery.codes.size, generatedAt: this.recovery.generatedAt };
  }

  regenerateRecovery(): RecoveryCodes {
    const codes = Array.from({ length: 10 }, () => randomCode(2, 5));
    const generatedAt = new Date(this.now()).toISOString();
    this.recovery = { codes: new Set(codes.map(norm)), generatedAt };
    return { codes, generatedAt };
  }

  /* ----------------------------------------------------------- passkeys */

  private newChallenge(type: Challenge['type']): { challengeId: string; challenge: string } {
    const challengeId = `chl_${randomId(9)}`;
    const challenge = randomId(32);
    this.challenges.set(challengeId, { challenge, type, expiresAt: this.now() + 5 * 60_000 });
    return { challengeId, challenge };
  }

  private requirePasskeysHere(): void {
    if (!this.passkeysWorkHere())
      throw new HttpError(
        412,
        'precondition_failed',
        'Passkeys aren’t available at this address. Open the server at a registered HTTPS address to use one.',
      );
  }

  registerOptions(): PasskeyChallenge {
    this.requirePasskeysHere();
    const { challengeId, challenge } = this.newChallenge('webauthn.create');
    return {
      challengeId,
      options: {
        rp: { id: window.location.hostname, name: 'Offtray' },
        user: { id: randomId(16), name: 'owner', displayName: 'Owner' },
        challenge,
        pubKeyCredParams: [
          { type: 'public-key', alg: -7 },
          { type: 'public-key', alg: -257 },
        ],
        timeout: 120_000,
        attestation: 'none',
        authenticatorSelection: { residentKey: 'required', userVerification: 'preferred' },
        excludeCredentials: this.passkeys
          .filter((p) => !p.id.startsWith('pk_seed_'))
          .map((p) => ({ type: 'public-key', id: p.id })),
      },
    };
  }

  private checkClientData(
    challengeId: string,
    credential: Record<string, unknown>,
    type: Challenge['type'],
  ): void {
    const ch = this.challenges.get(challengeId);
    this.challenges.delete(challengeId);
    if (!ch || ch.type !== type || ch.expiresAt < this.now())
      throw new HttpError(400, 'validation_failed', 'This passkey request expired. Try again.');
    const response = (credential.response ?? {}) as Record<string, unknown>;
    let data: { type?: string; challenge?: string; origin?: string } = {};
    try {
      data = JSON.parse(
        fromB64url(typeof response.clientDataJSON === 'string' ? response.clientDataJSON : ''),
      ) as typeof data;
    } catch {
      throw new HttpError(400, 'validation_failed', 'The passkey response could not be read.');
    }
    if (
      data.type !== type ||
      data.challenge !== ch.challenge ||
      data.origin !== window.location.origin
    )
      throw new HttpError(401, 'unauthenticated', 'The passkey response did not match.');
  }

  registerVerify(challengeId: string, name: string, credential: Record<string, unknown>): Passkey {
    this.checkClientData(challengeId, credential, 'webauthn.create');
    const response = (credential.response ?? {}) as Record<string, unknown>;
    if (typeof response.attestationObject !== 'string' || typeof credential.id !== 'string')
      throw new HttpError(400, 'validation_failed', 'The passkey response is incomplete.');
    const pk: Passkey = {
      id: credential.id,
      name,
      createdAt: new Date(this.now()).toISOString(),
      lastUsedAt: null,
    };
    this.passkeys.push(pk);
    return pk;
  }

  loginOptions(): PasskeyChallenge {
    this.guard();
    this.requirePasskeysHere();
    const { challengeId, challenge } = this.newChallenge('webauthn.get');
    return {
      challengeId,
      options: {
        challenge,
        rpId: window.location.hostname,
        allowCredentials: [],
        userVerification: 'preferred',
        timeout: 120_000,
      },
    };
  }

  loginVerify(challengeId: string, credential: Record<string, unknown>): void {
    this.guard();
    this.checkClientData(challengeId, credential, 'webauthn.get');
    const pk = this.passkeys.find((p) => p.id === credential.id);
    if (!pk) this.fail('This passkey isn’t registered on this server.');
    pk.lastUsedAt = new Date(this.now()).toISOString();
  }

  deletePasskey(id: string): void {
    const before = this.passkeys.length;
    this.passkeys = this.passkeys.filter((p) => p.id !== id);
    if (this.passkeys.length === before)
      throw new HttpError(404, 'not_found', 'Passkey not found.');
  }

  /* --------------------------------------------------------------- host */

  updateHost(origins: string[], relyingPartyId: string | null): HostConfig {
    for (const o of origins) {
      const u = new URL(o);
      if (u.protocol !== 'https:' || u.origin !== o)
        throw new HttpError(
          400,
          'validation_failed',
          `Only exact https:// origins are accepted: ${o}`,
        );
    }
    if (relyingPartyId !== this.host.relyingPartyId && this.host.relyingPartyId !== null) {
      // Changing the relying party invalidates passkeys bound to the old one.
      this.passkeys = [];
    }
    this.host = { ...this.host, origins, relyingPartyId };
    return this.host;
  }

  /* -------------------------------------------------------------- oauth */

  startOAuth(clientId: string, tenant?: string): OAuthAuthorization {
    const authorizationId = `oau_${randomId(9)}`;
    const state = randomId(16);
    const authorizationUrl = tenant
      ? `https://login.example.com/${encodeURIComponent(tenant)}/oauth2/v2.0/authorize?client_id=${encodeURIComponent(clientId)}&state=${state}`
      : `https://accounts.example.com/o/authorize?client_id=${encodeURIComponent(clientId)}&state=${state}`;
    const a = {
      authorizationId,
      authorizationUrl,
      redirectUri: `http://127.0.0.1:${this.host.listen.port}/api/v1/oauth/callback`,
      status: 'pending' as const,
      emailAddress: null,
      message: null,
      polls: 0,
      clientId,
    };
    this.oauth.set(authorizationId, a);
    return this.publicOAuth(a);
  }

  private publicOAuth(
    a: OAuthAuthorization & { polls: number; clientId: string },
  ): OAuthAuthorization {
    const { polls: _p, clientId: _c, ...rest } = a;
    return rest;
  }

  pollOAuth(id: string): OAuthAuthorization {
    const a = this.oauth.get(id);
    if (!a) throw new HttpError(404, 'not_found', 'Authorization not found.');
    if (a.status === 'pending') {
      a.polls += 1;
      const decided =
        this.oauthOverride ??
        (a.polls >= this.opts.oauthPolls
          ? a.clientId.includes('deny')
            ? 'denied'
            : a.clientId.includes('expire')
              ? 'expired'
              : 'complete'
          : null);
      if (decided && decided !== 'pending') {
        a.status = decided;
        a.authorizationUrl = null;
        if (decided === 'complete') a.emailAddress = this.oauthEmail;
        if (decided === 'denied') a.message = 'Access was denied on the consent screen.';
        if (decided === 'failed') a.message = 'The provider returned an error.';
      }
    }
    return this.publicOAuth(a);
  }

  consumeOAuth(id: string): string {
    const a = this.oauth.get(id);
    if (!a || a.status !== 'complete' || !a.emailAddress)
      throw new HttpError(409, 'conflict', 'That authorization is not complete.');
    this.oauth.delete(id);
    return a.emailAddress;
  }
}
