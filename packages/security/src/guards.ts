import { SESSION_COOKIE, SESSION_COOKIE_SECURE } from '@shm/contracts';

/**
 * Framework-agnostic request guards. Every function is pure: give it header
 * values, get a decision. The HTTP layer maps a rejection to the matching
 * `ApiErrorCode` (`forbidden` for Host, `origin_rejected` for Origin).
 */

export type GuardDecision = { ok: true } | { ok: false; reason: string };

const ok: GuardDecision = { ok: true };
const reject = (reason: string): GuardDecision => ({ ok: false, reason });

export interface OriginPolicy {
  /** Loopback port the server is bound to. */
  port: number;
  /**
   * Optional canonical origin for a deployment behind HTTPS
   * (e.g. `https://mail.example.com`). Exact origin only: no path, no userinfo.
   */
  canonicalOrigin?: string | null;
}

export interface ResolvedOriginPolicy {
  /** Exact Host header values accepted (lowercase). */
  hosts: ReadonlySet<string>;
  /** Exact Origin header values accepted. */
  origins: ReadonlySet<string>;
  /** The canonical origin is HTTPS, so cookies must be `Secure` and `__Host-` prefixed. */
  secure: boolean;
}

/** Validates the policy once and returns the exact allowlists. Throws on a malformed canonical origin. */
export function resolveOriginPolicy(policy: OriginPolicy): ResolvedOriginPolicy {
  const { port } = policy;
  if (!Number.isInteger(port) || port < 1 || port > 65535) {
    throw new RangeError('origin policy: port must be 1-65535');
  }
  const hosts = new Set<string>([`127.0.0.1:${port}`, `localhost:${port}`]);
  const origins = new Set<string>([`http://127.0.0.1:${port}`, `http://localhost:${port}`]);
  if (port === 80) {
    // Browsers omit the default port from Host and Origin.
    hosts.add('127.0.0.1');
    hosts.add('localhost');
    origins.add('http://127.0.0.1');
    origins.add('http://localhost');
  }
  let secure = false;
  if (policy.canonicalOrigin) {
    const canonical = parseCanonicalOrigin(policy.canonicalOrigin);
    origins.add(canonical.origin);
    hosts.add(canonical.host);
    const defaultPort = canonical.protocol === 'https:' ? '443' : '80';
    if (!canonical.port) hosts.add(`${canonical.hostname}:${defaultPort}`);
    secure = canonical.protocol === 'https:';
  }
  return { hosts, origins, secure };
}

function parseCanonicalOrigin(value: string): URL {
  let url: URL;
  try {
    url = new URL(value);
  } catch {
    throw new RangeError('origin policy: canonicalOrigin is not a URL');
  }
  if (url.protocol !== 'https:' && url.protocol !== 'http:') {
    throw new RangeError('origin policy: canonicalOrigin must be http(s)');
  }
  if (
    url.username ||
    url.password ||
    url.search ||
    url.hash ||
    (url.pathname !== '/' && url.pathname !== '') ||
    url.hostname.endsWith('.')
  ) {
    throw new RangeError('origin policy: canonicalOrigin must be a bare origin');
  }
  if (url.origin !== value.replace(/\/$/, '')) {
    throw new RangeError('origin policy: canonicalOrigin must be in canonical form');
  }
  return url;
}

/** Only these characters can appear in an allowed Host value. Anything else is rejected before comparison. */
const HOST_CHARS = /^[a-z0-9.:-]+$/;

/**
 * DNS-rebinding defence: the Host header must equal one of the exact allowed
 * values. Hostnames are case-insensitive, so the header is lowercased first;
 * everything else (trailing dots, userinfo, IPv6 literals, alternative IPv4
 * spellings, missing or extra ports, lists, whitespace) is rejected.
 */
export function checkHost(
  hostHeader: string | string[] | undefined | null,
  policy: ResolvedOriginPolicy,
): GuardDecision {
  if (hostHeader === undefined || hostHeader === null) return reject('host_missing');
  if (Array.isArray(hostHeader)) return reject('host_multiple');
  if (hostHeader.length === 0 || hostHeader.length > 260) return reject('host_invalid');
  const lowered = hostHeader.toLowerCase();
  if (!HOST_CHARS.test(lowered)) return reject('host_invalid');
  return policy.hosts.has(lowered) ? ok : reject('host_not_allowed');
}

const SAFE_METHODS = new Set(['GET', 'HEAD']);

export interface OriginCheckInput {
  method: string;
  /** Raw `Origin` header. */
  origin: string | string[] | undefined | null;
  /** Raw `Sec-Fetch-Site` header, when the client sent one. */
  secFetchSite?: string | string[] | undefined | null;
}

/**
 * Origin validation.
 *
 * State-changing requests (any method other than GET and HEAD):
 *   - `Origin` must be present, must not be `null`, and must exactly equal an
 *     allowed origin (byte-for-byte; browsers serialize origins in lowercase).
 *   - If `Sec-Fetch-Site` is present it must be `same-origin`.
 *
 * GET/HEAD (navigation, asset and API reads):
 *   - `Origin` may be absent (top-level navigation and same-origin GETs usually
 *     omit it). If present it must exactly equal an allowed origin; `null` is
 *     rejected.
 *   - If `Sec-Fetch-Site` is present it must be `same-origin` or `none` (the
 *     user typed the URL or opened a bookmark). `same-site` is rejected because
 *     every other port on 127.0.0.1 is "same site".
 *   - Requests without either header (the shell's own HTTP client, curl) pass
 *     this check; they still need a valid session cookie.
 */
export function checkOrigin(input: OriginCheckInput, policy: ResolvedOriginPolicy): GuardDecision {
  const method = input.method.toUpperCase();
  const origin = single(input.origin);
  const site = single(input.secFetchSite);
  if (origin === false || site === false) return reject('header_multiple');
  const safe = SAFE_METHODS.has(method);

  if (site !== undefined) {
    const s = site.toLowerCase();
    if (s !== 'same-origin' && !(safe && s === 'none')) return reject('fetch_site_rejected');
  }
  if (origin === undefined) return safe ? ok : reject('origin_missing');
  if (origin === 'null') return reject('origin_null');
  return policy.origins.has(origin) ? ok : reject('origin_mismatch');
}

function single(v: string | string[] | undefined | null): string | undefined | false {
  if (v === undefined || v === null) return undefined;
  if (Array.isArray(v)) return v.length === 1 ? v[0] : false;
  return v;
}

/* --------------------------------------------------------- forwarded headers */

export interface ForwardedInput {
  /** Socket peer address. */
  remoteAddress: string | undefined;
  headers: Readonly<Record<string, string | string[] | undefined>>;
  /** Exact peer addresses of trusted reverse proxies. Empty means "trust none" (the default). */
  trustedProxies: readonly string[];
}

export interface ForwardedDecision {
  /** True only when the peer is a configured trusted proxy. */
  trusted: boolean;
  /** Address to use for rate limiting and audit logs. Never for authentication. */
  clientAddress: string | null;
  /** Protocol reported by the trusted proxy, or null to use the socket's own. */
  protocol: 'http' | 'https' | null;
  /** Host reported by the trusted proxy, or null to use the Host header. */
  host: string | null;
}

/**
 * Decide whether `X-Forwarded-*` may be used. They are ignored unless the
 * direct peer is an explicitly configured trusted proxy, and they are never an
 * authentication mechanism. With a trusted proxy, the client address is the
 * right-most `X-Forwarded-For` entry that is not itself a trusted proxy.
 */
export function decideForwarded(input: ForwardedInput): ForwardedDecision {
  const peer = normalizeAddress(input.remoteAddress);
  const trustedSet = new Set(input.trustedProxies.map(normalizeAddress));
  if (peer === null || !trustedSet.has(peer)) {
    return { trusted: false, clientAddress: peer, protocol: null, host: null };
  }
  const header = (name: string): string[] => {
    const v = input.headers[name];
    const joined = Array.isArray(v) ? v.join(',') : (v ?? '');
    return joined
      .split(',')
      .map((s) => s.trim())
      .filter((s) => s.length > 0);
  };
  let client: string | null = peer;
  const chain = header('x-forwarded-for');
  for (let i = chain.length - 1; i >= 0; i--) {
    const addr = normalizeAddress(chain[i]);
    if (addr === null) break;
    client = addr;
    if (!trustedSet.has(addr)) break;
  }
  const proto = header('x-forwarded-proto').at(-1)?.toLowerCase();
  const host = header('x-forwarded-host').at(-1)?.toLowerCase() ?? null;
  return {
    trusted: true,
    clientAddress: client,
    protocol: proto === 'http' || proto === 'https' ? proto : null,
    host: host !== null && HOST_CHARS.test(host) ? host : null,
  };
}

function normalizeAddress(addr: string | undefined): string | null {
  if (!addr || addr.length > 64) return null;
  const a = addr.trim().toLowerCase();
  if (!/^[0-9a-f:.]+$/.test(a)) return null;
  return a.startsWith('::ffff:') && a.includes('.') ? a.slice(7) : a;
}

/* ------------------------------------------------------------------- cookies */

export function sessionCookieName(secure: boolean): string {
  return secure ? SESSION_COOKIE_SECURE : SESSION_COOKIE;
}

const COOKIE_VALUE = /^[A-Za-z0-9_-]{1,512}$/;

export interface SessionCookieOptions {
  value: string;
  /** True on HTTPS origins: adds `Secure` and uses the `__Host-` name. */
  secure: boolean;
  /** Omit for a browser-session cookie. */
  maxAgeSeconds?: number;
}

/** `Set-Cookie` value for the session cookie: HttpOnly, SameSite=Strict, Path=/, plus Secure and `__Host-` on HTTPS. Never a Domain attribute. */
export function buildSessionCookie(options: SessionCookieOptions): string {
  if (!COOKIE_VALUE.test(options.value)) throw new RangeError('cookie value must be base64url');
  const parts = [
    `${sessionCookieName(options.secure)}=${options.value}`,
    'Path=/',
    'HttpOnly',
    'SameSite=Strict',
  ];
  if (options.secure) parts.push('Secure');
  if (options.maxAgeSeconds !== undefined) {
    if (!Number.isInteger(options.maxAgeSeconds) || options.maxAgeSeconds < 0) {
      throw new RangeError('maxAgeSeconds must be a non-negative integer');
    }
    parts.push(`Max-Age=${options.maxAgeSeconds}`);
  }
  return parts.join('; ');
}

/** `Set-Cookie` value that clears the session cookie. */
export function buildClearedSessionCookie(secure: boolean): string {
  const parts = [`${sessionCookieName(secure)}=`, 'Path=/', 'HttpOnly', 'SameSite=Strict'];
  if (secure) parts.push('Secure');
  parts.push('Max-Age=0');
  return parts.join('; ');
}

/**
 * Extract the session token from a `Cookie` header. Returns null when the
 * cookie is absent, malformed or present more than once (cookie tossing).
 */
export function readSessionCookie(
  cookieHeader: string | undefined,
  secure: boolean,
): string | null {
  if (!cookieHeader || cookieHeader.length > 8192) return null;
  const name = sessionCookieName(secure);
  let found: string | null = null;
  for (const part of cookieHeader.split(';')) {
    const eq = part.indexOf('=');
    if (eq < 0) continue;
    if (part.slice(0, eq).trim() !== name) continue;
    if (found !== null) return null;
    found = part.slice(eq + 1).trim();
  }
  return found !== null && COOKIE_VALUE.test(found) ? found : null;
}
