/**
 * In-memory implementation of the route table, installed only in builds made
 * with VITE_FAKE_API=1 (dev and e2e). Validates requests with the contract
 * schemas, enforces the session token header on every session route, simulates latency and
 * streams `ServerEvent`s. Test controls live on `window.__FAKE_API__`.
 */
import {
  API_PREFIX,
  type Account,
  type AccountId,
  CSRF_HEADER,
  type ImapSmtpSettings,
  type Preferences,
  type ProviderCatalog,
  type ReauthorizeAccountRequest,
  type RouteDef,
  type RouteName,
  routes,
  type ServerEvent,
  type SessionInfo,
} from '@offtray/contracts';
import { setCsrfToken } from '../api/client';
import type { EventStreamLike, Transport } from '../api/transport';
import { FakeAi, FieldError } from './fakeAi';
import { FAKE_RECOVERY_CODES, FAKE_SETUP_CODE, FakeAuth } from './fakeAuth';
import { seedAccounts } from './dataset';
import { FakeDb, HttpError, type Scenario } from './fakeDb';
import { FakePush } from './fakePush';

const CSRF = 'fake-csrf-token-0123456789';

interface Compiled {
  name: RouteName;
  def: RouteDef;
  re: RegExp;
  paramCount: number;
}

const compiled: Compiled[] = (Object.entries(routes) as [RouteName, RouteDef][])
  .map(([name, def]) => ({
    name,
    def,
    re: new RegExp(`^${API_PREFIX}${def.path.replace(/:(\w+)/g, '(?<$1>[^/]+)')}$`),
    paramCount: (def.path.match(/:/g) ?? []).length,
  }))
  .sort((a, b) => a.paramCount - b.paramCount);

/** How `/meta` answers: an Offtray server, or the ways a wrong or missing server looks. */
export type FakeMetaMode = 'ok' | 'down' | 'html' | 'foreign' | 'old' | 'v2' | 'error';

export interface FakeControls {
  db: FakeDb;
  auth: FakeAuth;
  /** Web Push state (key, devices, preferences, test pushes sent). */
  push: FakePush;
  /** The one-time owner setup code "printed on the server console". */
  setupCode: string;
  /** Recovery codes valid at start in the signed-out scenarios. */
  recoveryCodes: readonly string[];
  setMeta: (mode: FakeMetaMode) => void;
  /** Ends this device's session as if revoked elsewhere (401s plus a `session_ended` event). */
  endSession: () => void;
  /** Issues a pairing code as if created on another signed-in device. */
  issuePairingCode: () => string;
  /** Redeems a pairing code issued by this fake (used to pair a second browser context). */
  redeemPairing: (code: string, deviceName: string) => boolean;
  /** Decide pending OAuth authorizations explicitly. */
  setOAuthOutcome: (status: 'complete' | 'denied' | 'failed' | 'expired' | null) => void;
  emit: (ev: ServerEvent) => void;
  /** Make the next call(s) of a route fail: `http` answers 503, `result` returns status "failed" (performAction only). */
  failNext: (route: RouteName, mode?: 'http' | 'result', times?: number) => void;
  setEventsDown: (down: boolean) => void;
  /** The version the fake server reports from now on (meta, status, the stream's `hello`). */
  setServerVersion: (version: string) => void;
  deliverNewMail: () => void;
  touchDraft: (draftId: string) => void;
  /** Simulated provider draft saves (ADR 0023): fail, recover, conflict, delete elsewhere. */
  providerDrafts: (
    action: 'fail' | 'recover' | 'conflict' | 'delete-elsewhere',
    draftId?: string,
  ) => void;
  latestDraftId: () => string | null;
  setLatency: (min: number, max: number) => void;
  /** Route names called so far (no payloads). */
  calls: { route: RouteName; method: string; body?: unknown }[];
  /** The local AI routes (`?fake.ai=on` starts enabled with a model). */
  ai: FakeAi;
}

declare global {
  interface Window {
    __FAKE_API__?: FakeControls;
    /** Installed by tests to let a second browser context redeem codes issued by the first. */
    __fakePeerRedeem?: (code: string, deviceName: string) => Promise<boolean>;
  }
}

class FakeEventStream implements EventStreamLike {
  onopen: ((ev: Event) => void) | null = null;
  onmessage: ((ev: MessageEvent<string>) => void) | null = null;
  onerror: ((ev: Event) => void) | null = null;
  closed = false;
  close(): void {
    this.closed = true;
  }
}

/** The real server's answer to a sensitive change from a session that did not sign in recently. */
function needsRecentSignIn(): HttpError {
  return new HttpError(
    403,
    'forbidden',
    'For your security, this needs a recent sign-in. Sign out and sign in again on this device, then try again.',
  );
}

function json(status: number, body: unknown): Response {
  return new Response(body === undefined ? null : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  });
}

function apiError(
  status: number,
  code: string,
  message: string,
  details?: { path: string; message: string }[],
  retryAfterSeconds?: number,
) {
  return json(status, {
    error: {
      code,
      message,
      requestId: `req_${Math.random().toString(36).slice(2, 10)}`,
      details,
      retryAfterSeconds,
    },
  });
}

export function installFakeApi(setTransport: (t: Transport) => void): FakeControls {
  const params = new URLSearchParams(window.location.search);
  const scenario = (params.get('fake.scenario') ?? 'default') as Scenario;
  const theme = params.get('fake.theme') as Preferences['theme'] | null;
  const density = params.get('fake.density') as Preferences['density'] | null;
  const latencyParam = params.get('fake.latency');
  let latency: [number, number] = latencyParam
    ? [Number(latencyParam), Number(latencyParam)]
    : [60, 160];

  const db = new FakeDb(() => Date.now(), scenario, {
    ...(theme ? { theme } : {}),
    ...(density ? { density } : {}),
    ...(params.get('fake.undoSend')
      ? { undoSendSeconds: Number(params.get('fake.undoSend')) }
      : {}),
  });

  // Owner setup and sign-in state. Defaults keep the app signed in on the desktop host.
  const authState = (params.get('fake.auth') ?? 'signed-in') as
    'signed-in' | 'signed-out' | 'needs-owner';
  const num = (key: string, fallback: number) => {
    const v = params.get(key);
    return v === null ? fallback : Number(v);
  };
  const auth = new FakeAuth(() => Date.now(), {
    mode:
      (params.get('fake.mode') as 'desktop-host' | 'headless' | null) ??
      (authState === 'signed-in' ? 'desktop-host' : 'headless'),
    setup: authState === 'needs-owner' ? 'needs_owner' : 'ready',
    passkeys: num('fake.passkeys', authState === 'needs-owner' ? 0 : 1),
    recovery: num('fake.recovery', authState === 'needs-owner' ? 0 : 1) === 1,
    lockoutSeconds: num('fake.lockout', 30),
    pairingSeconds: num('fake.pairing', 300),
    oauthPolls: num('fake.oauthPolls', 2),
  });
  const oauthEmail = params.get('fake.oauthEmail');
  if (oauthEmail) auth.oauthEmail = oauthEmail;
  let metaMode = (params.get('fake.meta') ?? 'ok') as FakeMetaMode;
  if (authState !== 'signed-in') db.signedOut = true;
  const ai = new FakeAi(params.get('fake.ai') === 'on');
  // `fake.outbox=unknown|held`: the next send waits for an owner decision.
  const hold = params.get('fake.outbox');
  if (hold === 'unknown' || hold === 'held') db.holdNext = hold;
  // `fake.bodies=too_expensive`: every body is the server's safe fallback.
  if (params.get('fake.bodies') === 'too_expensive') db.tooExpensive = true;
  // `fake.authRequired=personal,work`: those seeded accounts need a new sign-in.
  for (const key of (params.get('fake.authRequired') ?? '').split(',').filter(Boolean)) {
    const a = db.accounts.find((x) => x.id === `acc_${key}`);
    if (a)
      a.sync = {
        ...a.sync,
        phase: 'auth_required',
        errorCategory: 'auth',
        errorMessage: 'The provider refused the saved sign-in.',
        nextRetryAt: null,
      };
  }
  // A signed-in device already holds its session token (from an earlier sign-in).
  setCsrfToken(authState === 'signed-in' ? CSRF : null);
  if (authState === 'needs-owner') db.sessions = db.sessions.filter((x) => x.current);
  const current = () => db.sessions.find((x) => x.current);
  const push = new FakePush(() => Date.now());
  const signIn = (deviceName: string) => {
    db.signedOut = false;
    const now = Date.now();
    const kind = window.__OFFTRAY_SHELL__ ? ('desktop' as const) : ('browser' as const);
    db.sessions = [
      ...db.sessions.filter((x) => !x.current),
      {
        id: `ses_${now.toString(36)}` as SessionInfo['sessionId'],
        deviceName,
        kind,
        createdAt: new Date(now).toISOString(),
        lastSeenAt: new Date(now).toISOString(),
        expiresAt: new Date(now + 30 * 86_400_000).toISOString(),
        current: true,
      },
    ];
    return sessionInfo();
  };
  const sessionInfo = (): SessionInfo => {
    const cur = current();
    return {
      sessionId: (cur?.id ?? 'ses_current') as SessionInfo['sessionId'],
      deviceName: cur?.deviceName ?? 'This Mac',
      kind: cur?.kind ?? 'desktop',
      csrfToken: CSRF,
      expiresAt: cur?.expiresAt ?? new Date(Date.now() + 30 * 86_400_000).toISOString(),
      serverVersion: auth.serverVersion,
      apiVersion: 'v1',
      mode: auth.mode,
      demo: false,
    };
  };
  const streams = new Set<FakeEventStream>();
  let eventsDown = false;
  const failures = new Map<RouteName, { mode: 'http' | 'result'; times: number }>();
  const calls: FakeControls['calls'] = [];

  const emit = (ev: ServerEvent) => {
    for (const s of streams) {
      if (s.closed) {
        streams.delete(s);
        continue;
      }
      setTimeout(() => {
        if (!s.closed) s.onmessage?.(new MessageEvent('message', { data: JSON.stringify(ev) }));
      }, 20);
    }
  };
  db.emit = emit;

  const changed = (
    scope: Extract<ServerEvent, { type: 'changed' }>['scope'],
    accountId: string | null = null,
  ) =>
    setTimeout(
      () =>
        emit({
          type: 'changed',
          scope,
          accountId: accountId as AccountId | null,
          conversationIds: null,
        }),
      250,
    );

  const handle = async (
    name: RouteName,
    p: Record<string, string>,
    q: Record<string, unknown>,
    body: unknown,
    init: RequestInit,
  ): Promise<Response> => {
    switch (name) {
      case 'getSession':
        return json(200, sessionInfo());
      case 'getMeta':
        return json(200, auth.meta());
      case 'enroll': {
        const b = body as { code: string; deviceName: string };
        const peer = window.__fakePeerRedeem;
        await auth.enroll(b.code, peer ? (c) => peer(c, b.deviceName) : undefined);
        return json(200, signIn(b.deviceName));
      }
      case 'createPairingCode':
        return json(200, auth.createPairingCode());
      case 'cancelPairingCodes':
        auth.cancelPairingCodes();
        return new Response(null, { status: 204 });
      case 'passkeyRegisterOptions':
        return json(200, auth.registerOptions());
      case 'passkeyRegisterVerify': {
        const b = body as {
          challengeId: string;
          name: string;
          credential: Record<string, unknown>;
        };
        // Registration rotates the session; the fake keeps one token.
        return json(200, {
          passkey: auth.registerVerify(b.challengeId, b.name, b.credential),
          session: sessionInfo(),
        });
      }
      case 'passkeyLoginOptions':
        return json(200, auth.loginOptions());
      case 'passkeyLoginVerify': {
        const b = body as {
          challengeId: string;
          deviceName: string;
          credential: Record<string, unknown>;
        };
        auth.loginVerify(b.challengeId, b.credential);
        return json(200, signIn(b.deviceName));
      }
      case 'listPasskeys':
        return json(200, { items: auth.passkeys });
      case 'deletePasskey':
        auth.deletePasskey(p.passkeyId ?? '');
        return json(204, undefined);
      case 'getRecoveryStatus':
        return json(200, auth.recoveryStatus());
      case 'regenerateRecoveryCodes':
        return json(200, auth.regenerateRecovery());
      case 'recoverySignIn': {
        const b = body as { code: string; deviceName: string };
        auth.recoverySignIn(b.code);
        return json(200, signIn(b.deviceName));
      }
      case 'getHostConfig':
        return json(200, auth.host);
      case 'updateHostConfig': {
        const b = body as { origins: string[]; relyingPartyId: string | null };
        return json(200, auth.updateHost(b.origins, b.relyingPartyId));
      }
      case 'getOAuthRedirect':
        return json(200, { redirectUri: auth.oauthRedirectUri() });
      case 'startOAuth': {
        const b = body as { provider: string; clientId: string; tenant?: string };
        return json(
          200,
          auth.startOAuth(
            b.clientId,
            b.provider === 'microsoft-graph' ? (b.tenant ?? 'common') : undefined,
          ),
        );
      }
      case 'getOAuthAuthorization':
        return json(200, auth.pollOAuth(p.authorizationId ?? ''));
      case 'oauthCallback':
        return new Response('<!doctype html><title>Done</title><p>You can close this window.</p>', {
          status: 200,
          headers: { 'content-type': 'text/html' },
        });
      case 'suggestRecipients':
        return json(200, {
          items: db.suggestRecipients(
            String(q.q),
            q.accountId as string | undefined,
            Number(q.limit ?? 8),
          ),
        });
      case 'logout':
        db.signedOut = true;
        return json(204, undefined);
      case 'listDevices':
        return json(200, { items: db.sessions });
      case 'revokeDevice': {
        const target = db.sessions.find((s) => s.id === p.sessionId);
        db.sessions = db.sessions.filter((s) => s.id !== p.sessionId);
        push.forgetSession(p.sessionId ?? '');
        if (target?.current) {
          db.signedOut = true;
          emit({ type: 'session_ended' });
        }
        return json(204, undefined);
      }
      case 'getStatus':
        return json(200, {
          serverVersion: auth.serverVersion,
          apiVersion: 'v1',
          mode: auth.mode,
          demo: false,
          startedAt: new Date(Date.now() - 3_600_000).toISOString(),
          storage: { encrypted: true, cipher: 'sqlcipher (AES-256)', schemaVersion: 1 },
          accounts: db.accounts.map((a) => ({
            accountId: a.id,
            phase: a.sync.phase,
            pendingMutations: 0,
          })),
          outboxPending: [...db.outbox.values()].filter(
            (o) => o.status === 'undo_window' || o.status === 'scheduled',
          ).length,
        });
      case 'getPreferences':
        return json(200, db.prefs);
      case 'updatePreferences':
        db.prefs = { ...db.prefs, ...(body as Partial<Preferences>) };
        return json(200, db.prefs);
      case 'getProviderCatalog': {
        const catalog: ProviderCatalog = {
          presets: [
            {
              id: 'example-mail',
              name: 'Example Mail',
              provider: 'imap-smtp',
              status: 'fixture-tested',
              domains: ['example.com', 'example.net'],
              imap: { host: 'imap.example.com', port: 993, security: 'tls' },
              smtp: { host: 'smtp.example.com', port: 465, security: 'tls' },
              authMethods: ['app-password'],
              helpUrl: 'https://help.example.com/app-passwords',
              notes: [
                'Requires an app-specific password; your normal password will be rejected.',
                'Two-step verification must be on to create one.',
              ],
              automaticSentCopy: false,
            },
            {
              // Mirrors the server's `icloud` preset (its user-name guidance lives in the UI).
              id: 'icloud',
              name: 'iCloud Mail',
              provider: 'imap-smtp',
              status: 'implemented',
              domains: ['icloud.com', 'me.com', 'mac.com'],
              imap: { host: 'imap.mail.me.com', port: 993, security: 'tls' },
              smtp: { host: 'smtp.mail.me.com', port: 587, security: 'starttls' },
              authMethods: ['app-password'],
              helpUrl: 'https://support.apple.com/en-us/102525',
              notes: [
                'Requires an app-specific password created in your Apple Account settings.',
                'Not yet tested against a live iCloud account.',
              ],
              automaticSentCopy: false,
            },
            {
              id: 'quill-mail',
              name: 'Quill Mail',
              provider: 'imap-smtp',
              status: 'implemented',
              domains: ['quill.example.org'],
              imap: { host: 'mail.quill.example.org', port: 993, security: 'tls' },
              smtp: { host: 'mail.quill.example.org', port: 587, security: 'starttls' },
              authMethods: ['password', 'app-password'],
              helpUrl: null,
              notes: [
                'Implemented against the protocol specification; not yet tested against the live service.',
              ],
              automaticSentCopy: false,
            },
            {
              id: 'gmail',
              name: 'Gmail',
              provider: 'gmail',
              status: 'fixture-tested',
              domains: [],
              imap: null,
              smtp: null,
              authMethods: ['oauth2'],
              helpUrl: null,
              notes: [
                'Uses your own Google Cloud OAuth client; nothing is brokered by the project.',
                'Gmail saves sent messages itself.',
              ],
              automaticSentCopy: true,
            },
            {
              id: 'microsoft',
              name: 'Outlook.com / Microsoft 365',
              provider: 'microsoft-graph',
              status: 'fixture-tested',
              domains: ['outlook.example.com'],
              imap: null,
              smtp: null,
              authMethods: ['oauth2'],
              helpUrl: 'https://learn.example.com/register-an-app',
              notes: [
                'Uses your own Microsoft Entra app registration (a public client, no secret); nothing is brokered by the project.',
                'Microsoft saves sent messages itself.',
              ],
              automaticSentCopy: true,
            },
            {
              id: 'oauth-sample',
              name: 'Sample OAuth provider',
              provider: 'gmail',
              status: 'planned',
              domains: ['oauth.example.org'],
              imap: null,
              smtp: null,
              authMethods: ['oauth2'],
              helpUrl: null,
              notes: ['Sign-in through the provider is planned and not available yet.'],
              automaticSentCopy: true,
            },
          ],
        };
        return json(200, catalog);
      }
      case 'listAccounts':
        return json(200, { items: db.accounts });
      case 'testAccount': {
        // `body` was validated against the contract's `ImapSmtpSettings`.
        const s = body as ImapSmtpSettings;
        if (s.allowPrivateNetwork && db.signInStale) throw needsRecentSignIn();
        const tls = {
          protocol: 'TLSv1.3',
          cipher: 'TLS_AES_256_GCM_SHA384',
          keyExchangeGroup: 'X25519MLKEM768',
          postQuantum: true,
        };
        const badHost = s.imap.host.endsWith('.invalid');
        const badPass = s.auth.password === 'wrong';
        // A derived name part the fake "rejects": with a fallback it signs in
        // with the full address (as the real server's one retry does).
        const namePartRejected = s.auth.username.startsWith('full-only');
        const imapAuthFails = badPass || (namePartRejected && !s.auth.imapUsernameFallback);
        const imapAuthNote = imapAuthFails
          ? null
          : s.auth.imapUsernameFallback
            ? namePartRejected
              ? 'Signed in with your full email address as the user name (the name part alone was not accepted).'
              : 'Signed in with the name part of your email address as the user name.'
            : null;
        const smtpFails = s.auth.password === 'smtp-wrong';
        const steps = [
          {
            name: 'resolve',
            ok: !badHost,
            errorCategory: badHost ? 'permanent' : null,
            message: badHost ? 'The host name could not be resolved.' : null,
            tls: null,
          },
          ...(badHost
            ? []
            : [
                { name: 'imap_connect', ok: true, errorCategory: null, message: null, tls },
                {
                  name: 'imap_auth',
                  ok: !imapAuthFails,
                  errorCategory: imapAuthFails ? 'auth' : null,
                  message: imapAuthFails
                    ? 'The server rejected the username or app password.'
                    : imapAuthNote,
                  tls: null,
                },
                ...(imapAuthFails
                  ? []
                  : [
                      {
                        name: 'imap_capabilities',
                        ok: true,
                        errorCategory: null,
                        message: null,
                        tls: null,
                      },
                      { name: 'smtp_connect', ok: true, errorCategory: null, message: null, tls },
                      {
                        name: 'smtp_auth',
                        ok: !smtpFails,
                        errorCategory: smtpFails ? 'auth' : null,
                        message: smtpFails
                          ? 'The server rejected the username or app password.'
                          : null,
                        tls: null,
                      },
                    ]),
              ]),
        ];
        await new Promise((r) => setTimeout(r, 400));
        return json(200, {
          ok: steps.every((x) => x.ok),
          steps,
          capabilities: steps.every((x) => x.ok) ? seedAccounts(Date.now())[0]?.capabilities : null,
        });
      }
      case 'createAccount': {
        const req = body as {
          provider: string;
          displayName?: string;
          emailAddress?: string;
          authorizationId?: string;
          settings?: ImapSmtpSettings;
        };
        if (req.provider === 'imap-smtp' && req.settings?.allowPrivateNetwork && db.signInStale)
          throw needsRecentSignIn();
        if (req.provider === 'gmail' || req.provider === 'microsoft-graph')
          req.emailAddress = auth.consumeOAuth(req.authorizationId ?? '');
        const template = seedAccounts(Date.now())[req.provider === 'mock' ? 0 : 0] as Account;
        const n = db.accounts.length;
        const id = `acc_new${Date.now().toString(36)}` as AccountId;
        const account: Account = {
          ...template,
          id,
          provider:
            req.provider === 'mock' ||
            req.provider === 'gmail' ||
            req.provider === 'microsoft-graph'
              ? req.provider
              : 'imap-smtp',
          displayName:
            req.displayName ??
            (req.provider === 'mock'
              ? 'Demo'
              : req.provider === 'gmail'
                ? 'Gmail'
                : req.provider === 'microsoft-graph'
                  ? 'Outlook'
                  : 'New account'),
          emailAddress: req.emailAddress ?? 'demo@example.com',
          colorIndex: (n * 3 + 2) % 8,
          identities: template.identities.map((i) => ({
            ...i,
            accountId: id,
            address: req.emailAddress ?? 'demo@example.com',
          })),
          sync: { ...template.sync, phase: 'initial', progress: { done: 0, total: 120 } },
        };
        if (req.provider === 'mock' && db.accounts.length === 0) {
          const seeded = new FakeDb(() => Date.now(), 'default', db.prefs);
          db.accounts = seeded.accounts;
          db.mailboxes = seeded.mailboxes;
          db.convs = seeded.convs;
          changed('accounts');
          changed('conversations');
          changed('mailboxes');
          return json(200, db.accounts[0]);
        }
        db.accounts.push(account);
        changed('accounts');
        return json(200, account);
      }
      case 'reauthorizeAccount': {
        const a = db.account(p.accountId ?? '');
        if (db.signInStale)
          throw new HttpError(
            403,
            'forbidden',
            'For your security, this needs a recent sign-in. Sign out and sign in again on this device, then try again.',
          );
        const req = body as ReauthorizeAccountRequest;
        if (req.provider !== a.provider)
          throw new HttpError(
            400,
            'validation_failed',
            'These credentials are for another kind of account.',
          );
        if (req.provider === 'imap-smtp') {
          // Like a provider refusing the sign-in: nothing changes.
          if (req.password.includes('wrong'))
            throw new HttpError(
              502,
              'provider_error',
              'The mail server refused the user name or password.',
            );
        } else {
          const email = auth.consumeOAuth(req.authorizationId);
          if (email.trim().toLowerCase() !== a.emailAddress.trim().toLowerCase())
            throw new HttpError(
              409,
              'conflict',
              'These credentials are for a different mailbox than this account. Sign in with the account’s own address and try again.',
            );
        }
        a.sync = {
          ...a.sync,
          phase: a.sync.phase === 'paused' ? 'paused' : 'incremental',
          errorCategory: null,
          errorMessage: null,
          nextRetryAt: null,
        };
        emit({ type: 'sync', accountId: a.id, sync: a.sync });
        if (a.sync.phase === 'incremental')
          setTimeout(() => {
            a.sync = { ...a.sync, phase: 'idle', lastSuccessAt: new Date().toISOString() };
            emit({ type: 'sync', accountId: a.id, sync: a.sync });
          }, 1200);
        changed('accounts');
        return json(200, a);
      }
      case 'updateAccount': {
        const a = db.account(p.accountId ?? '');
        Object.assign(a, body);
        return json(200, a);
      }
      case 'deleteAccount': {
        const id = p.accountId ?? '';
        db.account(id);
        db.accounts = db.accounts.filter((a) => a.id !== id);
        db.mailboxes = db.mailboxes.filter((m) => m.accountId !== id);
        db.convs = db.convs.filter((c) => c.accountId !== id);
        changed('accounts');
        changed('conversations');
        return json(204, undefined);
      }
      case 'syncAccount': {
        const a = db.account(p.accountId ?? '');
        a.sync = { ...a.sync, phase: 'incremental', lastAttemptAt: new Date().toISOString() };
        emit({ type: 'sync', accountId: a.id, sync: a.sync });
        setTimeout(() => {
          a.sync = {
            ...a.sync,
            phase: 'idle',
            lastSuccessAt: new Date().toISOString(),
            errorCategory: null,
            errorMessage: null,
            nextRetryAt: null,
          };
          emit({ type: 'sync', accountId: a.id, sync: a.sync });
        }, 1200);
        return json(204, undefined);
      }
      case 'listMailboxes':
        return json(200, { items: db.mailboxList(q.accountId as string | undefined) });
      case 'listConversations':
        return json(200, db.list(q as Parameters<FakeDb['list']>[0]));
      case 'getViewCounts':
        return json(200, db.counts());
      case 'getConversation':
        return json(200, db.detail(p.conversationId ?? ''));
      case 'getMessageBody':
        return json(200, db.body(p.messageId as never, q.remoteImages === true));
      case 'getMessageHeaders':
        return json(200, { messageId: p.messageId, headers: db.rawHeaders(p.messageId as never) });
      case 'getMessageSource': {
        db.findMessage(p.messageId ?? '');
        return new Response(new Blob(['From: someone@example.com\r\n\r\nFabricated source\r\n']), {
          status: 200,
          headers: {
            'content-type': 'application/octet-stream',
            'content-disposition': 'attachment; filename="message.eml"',
          },
        });
      }
      case 'getAttachment': {
        const { c } = db.findMessage(p.messageId ?? '');
        const att = db
          .detail(c.id)
          .messages.flatMap((m) => m.attachments)
          .find((a) => a.id === p.attachmentId);
        if (!att) throw new HttpError(404, 'not_found', 'Attachment not found.');
        return new Response(
          new Blob([`Fabricated attachment ${att.filename}\n`], { type: 'text/plain' }),
          {
            status: 200,
            headers: {
              'content-type': att.mimeType,
              'content-disposition': `attachment; filename="${encodeURIComponent(att.filename)}"`,
              'x-content-type-options': 'nosniff',
            },
          },
        );
      }
      case 'search':
        return json(
          200,
          db.search(
            String(q.q),
            q.accountId as string | undefined,
            q.cursor as string | undefined,
            Number(q.limit),
          ),
        );
      case 'performAction': {
        const result = db.perform(body as never);
        changed('conversations');
        changed('mailboxes');
        return json(200, result);
      }
      case 'undoAction': {
        const result = db.undoOp(p.operationId ?? '');
        changed('conversations');
        return json(200, result);
      }
      case 'listFolders':
        return json(200, { items: db.folderList() });
      case 'createFolder': {
        const folder = db.createFolder(body as never);
        changed('folders');
        return json(200, folder);
      }
      case 'updateFolder': {
        const folder = db.updateFolder(p.folderId ?? '', body as never);
        changed('folders');
        return json(200, folder);
      }
      case 'deleteFolder':
        db.deleteFolder(p.folderId ?? '');
        changed('folders');
        return json(204, undefined);
      case 'createFolderRule': {
        const result = db.createFolderRule(p.folderId ?? '', body as never);
        changed('folders');
        return json(200, result);
      }
      case 'deleteFolderRule':
        db.deleteFolderRule(p.folderId ?? '', p.ruleId ?? '');
        changed('folders');
        return json(204, undefined);
      case 'listDrafts':
        return json(200, { items: [...db.drafts.values()] });
      case 'createDraft':
        return json(200, db.createDraft(body as never));
      case 'getDraft':
        return json(200, db.draft(p.draftId ?? ''));
      case 'updateDraft': {
        const b = body as { expectedRevision: number; content: never };
        return json(200, db.updateDraft(p.draftId ?? '', b.expectedRevision, b.content));
      }
      case 'deleteDraft':
        db.draft(p.draftId ?? '');
        db.drafts.delete(p.draftId ?? '');
        return json(204, undefined);
      case 'addDraftAttachment': {
        const headers = new Headers(init.headers);
        const blob = init.body instanceof Blob ? init.body : new Blob([]);
        return json(
          200,
          db.addAttachment(
            p.draftId ?? '',
            decodeURIComponent(headers.get('x-filename') ?? 'file'),
            headers.get('content-type') ?? 'application/octet-stream',
            blob.size,
          ),
        );
      }
      case 'removeDraftAttachment':
        return json(200, db.removeAttachment(p.draftId ?? '', p.attachmentId ?? ''));
      case 'sendDraft': {
        const b = body as { expectedRevision: number; sendAt?: string | null };
        const item = db.send(p.draftId ?? '', b.expectedRevision, b.sendAt ?? null);
        emit({ type: 'outbox', item });
        return json(200, item);
      }
      case 'listOutbox':
        return json(200, { items: [...db.outbox.values()] });
      case 'cancelOutboxItem': {
        const item = db.cancel(p.outboxId ?? '');
        emit({ type: 'outbox', item });
        changed('drafts');
        return json(200, item);
      }
      case 'resolveOutboxItem': {
        const b = body as { action: 'mark_sent' | 'restore_draft' | 'send_now' };
        const item = db.resolve(p.outboxId ?? '', b.action);
        emit({ type: 'outbox', item });
        changed('drafts');
        return json(200, item);
      }
      case 'getAiSettings':
        return json(200, ai.settings);
      case 'updateAiSettings': {
        const settings = ai.update(body as never);
        changed('preferences');
        return json(200, settings);
      }
      case 'listAiModels':
        return json(200, ai.listModels());
      case 'runAiTask': {
        const b = body as { taskId: string; task: never; conversationId: string };
        return json(200, await ai.run(db, b.taskId, b.task, b.conversationId));
      }
      case 'cancelAiTask':
        ai.cancel(p.taskId ?? '');
        return json(204, undefined);
      case 'getPushState':
        return json(200, push.state(db.sessions, current()?.id ?? null));
      case 'enablePush':
        return json(200, push.enable());
      case 'createPushSubscription': {
        const me = current();
        if (!me) return apiError(401, 'unauthenticated', 'Sign in again.');
        return json(200, push.subscribe(body as never, me));
      }
      case 'deletePushSubscription':
        return push.remove(p.subscriptionId ?? '')
          ? json(204, undefined)
          : apiError(404, 'not_found', 'Not found.');
      case 'testPush':
        return json(200, push.test(current()?.id ?? null));
      case 'updatePushPreferences':
        push.preferences = { ...push.preferences, ...(body as object) };
        return json(200, push.preferences);
      case 'desktopExchange':
      case 'events':
        return apiError(404, 'not_found', 'Not available in the fake API.');
    }
  };

  const fetchImpl = async (input: string, init: RequestInit): Promise<Response> => {
    const url = new URL(input, window.location.origin);
    const method = (init.method ?? 'GET').toUpperCase();
    const match = compiled.find((c) => c.def.method === method && c.re.test(url.pathname));
    const [lo, hi] = latency;
    await new Promise((r) => setTimeout(r, lo + Math.random() * (hi - lo)));
    if (!match) return apiError(404, 'not_found', 'No such route.');
    const { name, def } = match;
    const headers = new Headers(init.headers);

    if (name === 'getMeta' && metaMode !== 'ok') {
      calls.push({ route: name, method });
      switch (metaMode) {
        case 'down':
          throw new TypeError('Failed to fetch');
        case 'html':
          return new Response('<!doctype html><title>Router</title><h1>Welcome</h1>', {
            status: 200,
            headers: { 'content-type': 'text/html' },
          });
        case 'foreign':
          return json(200, { name: 'some-other-service', version: '2.4' });
        case 'old':
          return apiError(404, 'not_found', 'No such route.');
        case 'v2':
          return json(200, { ...auth.meta(), apiVersion: 'v2', serverVersion: '3.0.0' });
        case 'error':
          return apiError(503, 'unavailable', 'The server is starting.');
      }
    }

    let body: unknown;
    if (typeof init.body === 'string') {
      try {
        body = JSON.parse(init.body);
      } catch {
        return apiError(400, 'validation_failed', 'Body is not JSON.');
      }
    }
    calls.push({ route: name, method, body });

    if (db.signedOut && def.auth === 'session')
      return apiError(401, 'unauthenticated', 'Sign in again.');
    // Like the real server: every session route (GET included) needs the
    // session token header; the cookie alone never authenticates.
    if (def.auth === 'session' && headers.get(CSRF_HEADER) !== CSRF)
      return apiError(401, 'unauthenticated', 'Missing or invalid session token.');

    const failure = failures.get(name);
    if (failure && failure.times > 0) {
      failure.times -= 1;
      if (failure.mode === 'http')
        return apiError(503, 'unavailable', 'The server is temporarily unavailable.');
    }

    const groups = (url.pathname.match(match.re)?.groups ?? {}) as Record<string, string>;
    if (def.params) {
      const r = def.params.safeParse(groups);
      if (!r.success) return apiError(400, 'validation_failed', 'Invalid path parameters.');
    }
    let query: Record<string, unknown> = {};
    if (def.query) {
      const r = def.query.safeParse(Object.fromEntries(url.searchParams));
      if (!r.success) {
        return apiError(
          400,
          'validation_failed',
          'Invalid query.',
          r.error.issues.map((i) => ({ path: i.path.join('.'), message: i.message })),
        );
      }
      query = r.data as Record<string, unknown>;
    }
    if (def.body) {
      const r = def.body.safeParse(body);
      if (!r.success) {
        return apiError(
          400,
          'validation_failed',
          'Invalid request body.',
          r.error.issues.map((i) => ({ path: i.path.join('.'), message: i.message })),
        );
      }
      body = r.data;
    }
    try {
      if (failure?.mode === 'result' && name === 'performAction') {
        const b = body as { operationId: string; conversationIds: string[] };
        return json(200, {
          operationId: b.operationId,
          status: 'failed',
          affectedConversationIds: [],
          undoable: false,
          failures: b.conversationIds.map((id) => ({
            id,
            category: 'transient',
            message: 'The provider did not respond.',
          })),
        });
      }
      return await handle(name, groups, query, body, init);
    } catch (e) {
      if (e instanceof HttpError)
        return apiError(e.status, e.code, e.message, undefined, e.retryAfterSeconds);
      if (e instanceof FieldError)
        return apiError(400, 'validation_failed', 'The request is invalid.', [
          { path: e.path, message: e.message },
        ]);
      return apiError(500, 'internal', 'Fake server error.');
    }
  };

  const openEvents = (_url: string, headers: Record<string, string>): EventStreamLike => {
    const s = new FakeEventStream();
    setTimeout(() => {
      if (s.closed) return;
      if (eventsDown || db.signedOut || headers[CSRF_HEADER] !== CSRF) {
        s.onerror?.(new Event('error'));
        return;
      }
      streams.add(s);
      s.onopen?.(new Event('open'));
      s.onmessage?.(
        new MessageEvent('message', {
          data: JSON.stringify({
            type: 'hello',
            serverVersion: auth.serverVersion,
            apiVersion: 'v1',
          }),
        }),
      );
    }, 40);
    return s;
  };

  setTransport({ fetch: fetchImpl, openEvents });

  const controls: FakeControls = {
    db,
    auth,
    push,
    setupCode: FAKE_SETUP_CODE,
    recoveryCodes: FAKE_RECOVERY_CODES,
    setMeta: (mode) => {
      metaMode = mode;
    },
    endSession: () => {
      db.signedOut = true;
      emit({ type: 'session_ended' });
    },
    issuePairingCode: () => auth.createPairingCode().code,
    redeemPairing: (code, deviceName) => {
      if (!auth.redeemPairing(code)) return false;
      const now = Date.now();
      db.sessions.push({
        id: `ses_peer${now.toString(36)}` as SessionInfo['sessionId'],
        deviceName,
        kind: 'browser',
        createdAt: new Date(now).toISOString(),
        lastSeenAt: new Date(now).toISOString(),
        expiresAt: new Date(now + 30 * 86_400_000).toISOString(),
        current: false,
      });
      return true;
    },
    setOAuthOutcome: (status) => {
      auth.oauthOverride = status;
    },
    emit,
    calls,
    ai,
    failNext: (route, mode = 'http', times = 1) => failures.set(route, { mode, times }),
    setEventsDown: (down) => {
      eventsDown = down;
      if (down) {
        for (const s of streams) {
          streams.delete(s);
          s.onerror?.(new Event('error'));
        }
      }
    },
    setServerVersion: (version) => {
      auth.serverVersion = version;
    },
    deliverNewMail: () => {
      const c = db.convs.find((x) => x.location === 'archive');
      if (!c) return;
      c.location = 'inbox';
      c.unread = true;
      const last = c.messages[c.messages.length - 1];
      if (last) last.at = Date.now();
      // Rules run with the sync batch that stores the new message (ADR 0025).
      db.routeNewMail(c);
      db.convs.sort((a, b) => (b.messages.at(-1)?.at ?? 0) - (a.messages.at(-1)?.at ?? 0));
      emit({ type: 'new_mail', accountId: c.accountId, count: 1 });
    },
    touchDraft: (id) => {
      db.touchDraft(id);
    },
    providerDrafts: (action, id) => {
      if (action === 'fail') db.providerDrafts = 'failing';
      else if (action === 'recover') db.recoverProviderDrafts();
      else if (id && action === 'conflict') db.providerConflict(id);
      else if (id) db.deleteDraftElsewhere(id);
    },
    latestDraftId: () => [...db.drafts.keys()].at(-1) ?? null,
    setLatency: (min, max) => {
      latency = [min, max];
    },
  };
  window.__FAKE_API__ = controls;
  return controls;
}
