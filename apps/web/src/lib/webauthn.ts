/**
 * WebAuthn ceremonies with the standard JSON forms the server speaks
 * (`PublicKeyCredentialCreationOptionsJSON` / `RequestOptionsJSON` in,
 * `PublicKeyCredential.toJSON()` out). Uses the browser's own
 * `parse*OptionsFromJSON` and `toJSON` where available and a small,
 * tested base64url fallback otherwise (older WebKit).
 */

/* ---------------------------------------------------------------- base64url */

export function bytesToBase64url(bytes: ArrayBuffer | ArrayBufferView): string {
  const view =
    bytes instanceof ArrayBuffer
      ? new Uint8Array(bytes)
      : new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let binary = '';
  for (let i = 0; i < view.length; i += 1) binary += String.fromCharCode(view[i] ?? 0);
  return btoa(binary).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
}

export function base64urlToBytes(value: string): Uint8Array<ArrayBuffer> {
  if (!/^[A-Za-z0-9_-]*={0,2}$/.test(value)) throw new TypeError('not base64url');
  const b64 = value.replace(/-/g, '+').replace(/_/g, '/').replace(/=+$/, '');
  const padded = b64 + '='.repeat((4 - (b64.length % 4)) % 4);
  const binary = atob(padded);
  const out = new Uint8Array(new ArrayBuffer(binary.length));
  for (let i = 0; i < binary.length; i += 1) out[i] = binary.charCodeAt(i);
  return out;
}

/* ------------------------------------------------------------- availability */

export type PasskeyUnavailableReason =
  /** Not HTTPS (and not localhost): browsers only offer passkeys on secure pages. */
  | 'insecure'
  /** Opened at an IP address such as 127.0.0.1: passkeys need a domain name. */
  | 'ip-address'
  /** This browser or webview has no WebAuthn (e.g. an embedded webview). */
  | 'unsupported'
  /**
   * The server says this address can't use passkeys (`ServerMeta.auth.passkeysAvailable`):
   * passkeys work only at a registered HTTPS origin with a relying-party ID.
   */
  | 'origin';

export interface PasskeySupport {
  available: boolean;
  reason: PasskeyUnavailableReason | null;
}

const IPV4 = /^\d{1,3}(\.\d{1,3}){3}$/;

export function isIpAddressHost(hostname: string): boolean {
  return IPV4.test(hostname) || hostname.includes(':') || hostname.startsWith('[');
}

/** What this page can do with passkeys, from feature detection and the address it was opened at. */
export function passkeySupport(
  env: {
    secure: boolean;
    hostname: string;
    hasApi: boolean;
  } = {
    secure: typeof window !== 'undefined' && window.isSecureContext,
    hostname: typeof location !== 'undefined' ? location.hostname : '',
    hasApi:
      typeof window !== 'undefined' &&
      typeof window.PublicKeyCredential === 'function' &&
      typeof navigator.credentials?.create === 'function',
  },
): PasskeySupport {
  if (!env.hasApi) return { available: false, reason: 'unsupported' };
  if (!env.secure) return { available: false, reason: 'insecure' };
  if (isIpAddressHost(env.hostname)) return { available: false, reason: 'ip-address' };
  return { available: true, reason: null };
}

/* ----------------------------------------------------------------- options */

type Json = Record<string, unknown>;

interface PkcStatics {
  parseCreationOptionsFromJSON?: (o: Json) => PublicKeyCredentialCreationOptions;
  parseRequestOptionsFromJSON?: (o: Json) => PublicKeyCredentialRequestOptions;
}

function statics(): PkcStatics | null {
  if (typeof window === 'undefined' || typeof window.PublicKeyCredential !== 'function')
    return null;
  return window.PublicKeyCredential as unknown as PkcStatics;
}

const asString = (v: unknown, field: string): string => {
  if (typeof v !== 'string') throw new TypeError(`${field} must be a base64url string`);
  return v;
};

function descriptors(list: unknown): PublicKeyCredentialDescriptor[] | undefined {
  if (!Array.isArray(list)) return undefined;
  return list.map((d: Json) => ({
    type: 'public-key',
    id: base64urlToBytes(asString(d.id, 'credential id')),
    ...(Array.isArray(d.transports)
      ? { transports: d.transports as AuthenticatorTransport[] }
      : {}),
  }));
}

/** Fallback for `PublicKeyCredential.parseCreationOptionsFromJSON`. */
export function creationOptionsFromJSON(json: Json): PublicKeyCredentialCreationOptions {
  const user = (json.user ?? {}) as Json;
  const out: Json = {
    ...json,
    challenge: base64urlToBytes(asString(json.challenge, 'challenge')),
    user: { ...user, id: base64urlToBytes(asString(user.id, 'user.id')) },
  };
  const exclude = descriptors(json.excludeCredentials);
  if (exclude) out.excludeCredentials = exclude;
  return out as unknown as PublicKeyCredentialCreationOptions;
}

/** Fallback for `PublicKeyCredential.parseRequestOptionsFromJSON`. */
export function requestOptionsFromJSON(json: Json): PublicKeyCredentialRequestOptions {
  const out: Json = { ...json, challenge: base64urlToBytes(asString(json.challenge, 'challenge')) };
  const allow = descriptors(json.allowCredentials);
  if (allow) out.allowCredentials = allow;
  return out as unknown as PublicKeyCredentialRequestOptions;
}

export function parseCreationOptions(json: Json): PublicKeyCredentialCreationOptions {
  const native = statics()?.parseCreationOptionsFromJSON;
  if (typeof native === 'function') return native.call(window.PublicKeyCredential, json);
  return creationOptionsFromJSON(json);
}

export function parseRequestOptions(json: Json): PublicKeyCredentialRequestOptions {
  const native = statics()?.parseRequestOptionsFromJSON;
  if (typeof native === 'function') return native.call(window.PublicKeyCredential, json);
  return requestOptionsFromJSON(json);
}

/* -------------------------------------------------------------- credential */

/** The minimal shape of a `PublicKeyCredential` this module reads; lets tests pass plain objects. */
export interface CredentialLike {
  id: string;
  rawId: ArrayBuffer;
  type: string;
  authenticatorAttachment?: string | null;
  response: {
    clientDataJSON: ArrayBuffer;
    attestationObject?: ArrayBuffer;
    authenticatorData?: ArrayBuffer;
    signature?: ArrayBuffer;
    userHandle?: ArrayBuffer | null;
    getTransports?: () => string[];
    getPublicKey?: () => ArrayBuffer | null;
    getPublicKeyAlgorithm?: () => number;
    getAuthenticatorData?: () => ArrayBuffer;
  };
  getClientExtensionResults?: () => AuthenticationExtensionsClientOutputs;
  toJSON?: () => unknown;
}

/** Fallback for `PublicKeyCredential.prototype.toJSON` (registration and assertion). */
export function credentialToJSONFallback(cred: CredentialLike): Json {
  const r = cred.response;
  const response: Json = { clientDataJSON: bytesToBase64url(r.clientDataJSON) };
  if (r.attestationObject) {
    response.attestationObject = bytesToBase64url(r.attestationObject);
    const authData = r.getAuthenticatorData?.();
    if (authData) response.authenticatorData = bytesToBase64url(authData);
    response.transports = r.getTransports?.() ?? [];
    const pk = r.getPublicKey?.();
    if (pk) response.publicKey = bytesToBase64url(pk);
    const alg = r.getPublicKeyAlgorithm?.();
    if (typeof alg === 'number') response.publicKeyAlgorithm = alg;
  } else {
    if (r.authenticatorData) response.authenticatorData = bytesToBase64url(r.authenticatorData);
    if (r.signature) response.signature = bytesToBase64url(r.signature);
    if (r.userHandle) response.userHandle = bytesToBase64url(r.userHandle);
  }
  return {
    id: cred.id,
    rawId: bytesToBase64url(cred.rawId),
    type: cred.type,
    authenticatorAttachment: cred.authenticatorAttachment ?? null,
    clientExtensionResults: cred.getClientExtensionResults?.() ?? {},
    response,
  };
}

export function credentialToJSON(cred: CredentialLike): Json {
  if (typeof cred.toJSON === 'function') {
    const out = cred.toJSON();
    if (out && typeof out === 'object') return out as Json;
  }
  return credentialToJSONFallback(cred);
}

/* -------------------------------------------------------------- ceremonies */

export async function createPasskey(
  options: Json,
  signal?: AbortSignal,
): Promise<Record<string, unknown>> {
  const cred = await navigator.credentials.create({
    publicKey: parseCreationOptions(options),
    signal,
  });
  if (!cred) throw new DOMException('No credential was created.', 'NotAllowedError');
  return credentialToJSON(cred as unknown as CredentialLike);
}

export async function getPasskeyAssertion(
  options: Json,
  signal?: AbortSignal,
): Promise<Record<string, unknown>> {
  const cred = await navigator.credentials.get({
    publicKey: parseRequestOptions(options),
    signal,
  });
  if (!cred) throw new DOMException('No passkey was chosen.', 'NotAllowedError');
  return credentialToJSON(cred as unknown as CredentialLike);
}

/** Calm, display-safe text for a failed browser ceremony. */
export function webauthnErrorMessage(e: unknown, kind: 'create' | 'get'): string {
  const name = e instanceof DOMException || e instanceof Error ? e.name : '';
  if (name === 'NotAllowedError' || name === 'AbortError')
    return kind === 'get'
      ? 'No passkey was used. The request was cancelled or timed out; try again when you’re ready.'
      : 'No passkey was created. The request was cancelled or timed out; try again when you’re ready.';
  if (name === 'InvalidStateError')
    return 'This device already has a passkey for this server. You can use that one to sign in.';
  if (name === 'SecurityError')
    return 'Your browser refused to use a passkey at this address. Passkeys need the server’s registered HTTPS address.';
  if (name === 'NotSupportedError')
    return 'This browser or device can’t create the kind of passkey the server asked for.';
  return 'The passkey request didn’t complete. Try again.';
}
