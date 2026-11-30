/**
 * Log redaction. `PINO_REDACT_PATHS` is meant for pino's `redact.paths`;
 * `redact()` is a defensive deep copy for anything logged outside pino's
 * request serializers (error details, structured fields).
 */

export const REDACTED = '[REDACTED]';

/** Field names whose values are never logged (compared case-insensitively, ignoring `-` and `_`). */
export const SENSITIVE_KEYS: readonly string[] = [
  'authorization',
  'proxyauthorization',
  'cookie',
  'setcookie',
  'xcsrftoken',
  'csrftoken',
  'password',
  'passphrase',
  'secret',
  'clientsecret',
  'token',
  'accesstoken',
  'refreshtoken',
  'idtoken',
  'sessiontoken',
  'bootstrapsecret',
  'databasekey',
  'apikey',
  'authorizationcode',
  'oauthcode',
  'privatekey',
];

const SENSITIVE = new Set(SENSITIVE_KEYS);

function normalizeKey(k: string): string {
  return k.toLowerCase().replace(/[-_]/g, '');
}

export function isSensitiveKey(key: string): boolean {
  return SENSITIVE.has(normalizeKey(key));
}

/** Paths for pino's `redact` option (pino uses fast-redact path syntax). */
export const PINO_REDACT_PATHS: readonly string[] = [
  'req.headers.authorization',
  'req.headers["proxy-authorization"]',
  'req.headers.cookie',
  'req.headers["x-csrf-token"]',
  'res.headers["set-cookie"]',
  'headers.authorization',
  'headers.cookie',
  'headers["set-cookie"]',
  'headers["x-csrf-token"]',
  '*.password',
  '*.passphrase',
  '*.secret',
  '*.token',
  '*.accessToken',
  '*.refreshToken',
  '*.idToken',
  '*.csrfToken',
  '*.bootstrapSecret',
  '*.databaseKey',
  '*.clientSecret',
  '*.privateKey',
];

const BEARER = /\b(Bearer|Basic)\s+[A-Za-z0-9._~+/=-]+/gi;

/**
 * Deep-copy `value`, replacing the values of sensitive keys with `[REDACTED]`
 * and scrubbing `Bearer`/`Basic` credentials inside strings. Handles cycles and
 * caps depth so it can be used on arbitrary error objects.
 */
export function redact<T>(value: T, maxDepth = 8): T {
  const seen = new WeakSet<object>();
  const walk = (v: unknown, depth: number): unknown => {
    if (typeof v === 'string') return v.replace(BEARER, `$1 ${REDACTED}`);
    if (typeof v !== 'object' || v === null) return v;
    if (seen.has(v)) return '[Circular]';
    if (depth >= maxDepth) return '[Truncated]';
    seen.add(v);
    if (Buffer.isBuffer(v) || ArrayBuffer.isView(v)) return '[Binary]';
    if (Array.isArray(v)) return v.map((x) => walk(x, depth + 1));
    const out: Record<string, unknown> = {};
    const source = v instanceof Error ? { name: v.name, message: v.message, ...(v as object) } : v;
    for (const [k, inner] of Object.entries(source)) {
      out[k] = isSensitiveKey(k) ? REDACTED : walk(inner, depth + 1);
    }
    return out;
  };
  return walk(value, 0) as T;
}

/** Security-relevant events recorded in the security event log (`@shm/storage` `securityEvents`). */
export const SecurityEventType = {
  SessionCreated: 'session_created',
  SessionRotated: 'session_rotated',
  SessionRevoked: 'session_revoked',
  SessionsRevokedAll: 'sessions_revoked_all',
  SessionExpired: 'session_expired',
  BootstrapExchanged: 'bootstrap_exchanged',
  BootstrapFailed: 'bootstrap_failed',
  BootstrapLocked: 'bootstrap_locked',
  HostRejected: 'host_rejected',
  OriginRejected: 'origin_rejected',
  CsrfFailed: 'csrf_failed',
  RateLimited: 'rate_limited',
  SecretStoreRefused: 'secret_store_refused',
  DatabaseKeyRejected: 'database_key_rejected',
  AccountAdded: 'account_added',
  AccountRemoved: 'account_removed',
  BackupCreated: 'backup_created',
} as const;
export type SecurityEventType = (typeof SecurityEventType)[keyof typeof SecurityEventType];
