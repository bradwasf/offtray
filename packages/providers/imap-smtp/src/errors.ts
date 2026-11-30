/**
 * Maps imapflow, nodemailer, TLS and socket errors to ProviderError with an
 * accurate category, a fixed safe message and a short diagnostic (codes only,
 * never server text, which can echo addresses or folder names).
 */
import { ProviderError, type ErrorCategory } from '@shm/contracts';

const TLS_CODES = new Set([
  'CERT_HAS_EXPIRED',
  'CERT_NOT_YET_VALID',
  'ERR_TLS_CERT_ALTNAME_INVALID',
  'UNABLE_TO_VERIFY_LEAF_SIGNATURE',
  'UNABLE_TO_GET_ISSUER_CERT',
  'UNABLE_TO_GET_ISSUER_CERT_LOCALLY',
  'SELF_SIGNED_CERT_IN_CHAIN',
  'DEPTH_ZERO_SELF_SIGNED_CERT',
  'CERT_REVOKED',
  'CERT_UNTRUSTED',
  'CERT_REJECTED',
  'CERT_SIGNATURE_FAILURE',
  'INVALID_CA',
  'HOSTNAME_MISMATCH',
  'EPROTO',
  'ETLS',
  'STARTTLS_INJECTION',
  'ERR_SSL_WRONG_VERSION_NUMBER',
  'UPGRADE_TIMEOUT',
]);

const NETWORK_CODES = new Set([
  'ECONNRESET',
  'ECONNREFUSED',
  'ECONNABORTED',
  'ETIMEDOUT',
  'ETIMEOUT',
  'EPIPE',
  'EHOSTUNREACH',
  'ENETUNREACH',
  'ENETDOWN',
  'EAI_AGAIN',
  'ESOCKET',
  'ECONNECTION',
  'NoConnection',
  'EConnectionClosed',
  'ClosedAfterConnectText',
  'ClosedAfterConnectTLS',
  'CONNECT_TIMEOUT',
  'GREETING_TIMEOUT',
  'SOCKET_TIMEOUT',
  'StateLogout',
]);

interface ErrorShape {
  code?: unknown;
  originalCode?: unknown;
  authenticationFailed?: unknown;
  tlsFailed?: unknown;
  serverResponseCode?: unknown;
  responseStatus?: unknown;
  responseCode?: unknown;
  throttleReset?: unknown;
  mailboxMissing?: unknown;
  cause?: unknown;
  library?: unknown;
  reason?: unknown;
}

function str(value: unknown): string | null {
  return typeof value === 'string' && value ? value : null;
}

function* chain(err: unknown): Generator<ErrorShape> {
  let current: unknown = err;
  for (let depth = 0; depth < 5 && current && typeof current === 'object'; depth++) {
    const shape: ErrorShape = current;
    yield shape;
    current = shape.cause;
  }
}

/** Finds a TLS failure anywhere in the cause chain. */
export function tlsFailureCode(err: unknown): string | null {
  for (const e of chain(err)) {
    for (const code of [str(e.code), str(e.originalCode)]) {
      if (
        code &&
        (TLS_CODES.has(code) || code.startsWith('ERR_SSL_') || code.startsWith('ERR_TLS_'))
      ) {
        return code;
      }
    }
    if (e.tlsFailed === true) {
      return str(e.code) ?? 'TLS';
    }
    if (typeof e.library === 'string' && /SSL/i.test(e.library)) {
      return str(e.code) ?? 'SSL';
    }
  }
  return null;
}

/**
 * The library error is deliberately NOT attached as `cause`: its message can
 * contain server response text, which may echo addresses or folder names.
 */
function make(
  category: ErrorCategory,
  message: string,
  diagnostic: string,
  _source: unknown,
  retryAfterMs?: number,
): ProviderError {
  return new ProviderError(category, message, {
    diagnostic,
    ...(retryAfterMs !== undefined ? { retryAfterMs } : {}),
  });
}

const IMAP_CODE_CATEGORIES: Record<string, ErrorCategory> = {
  AUTHENTICATIONFAILED: 'auth',
  AUTHORIZATIONFAILED: 'auth',
  EXPIRED: 'auth',
  PRIVACYREQUIRED: 'tls',
  LIMIT: 'rate_limited',
  UNAVAILABLE: 'transient',
  INUSE: 'transient',
  SERVERBUG: 'transient',
  NONEXISTENT: 'not_found',
  TRYCREATE: 'not_found',
  OVERQUOTA: 'permanent',
  NOPERM: 'permanent',
  CANNOT: 'permanent',
  ALREADYEXISTS: 'conflict',
  CONTACTADMIN: 'permanent',
};

const SAFE_MESSAGES: Record<ErrorCategory, string> = {
  auth: 'The server rejected the credentials',
  transient: 'The mail server could not be reached or the connection was interrupted',
  rate_limited: 'The mail server is limiting requests',
  invalid_cursor: 'Sync state is out of date',
  conflict: 'The server state changed',
  not_found: 'The item no longer exists on the server',
  unsupported: 'The server does not support this operation',
  tls: 'A secure connection could not be established',
  ambiguous: 'The outcome is unknown',
  permanent: 'The server refused the request',
};

/** Classifies an IMAP-side failure. */
export function imapError(err: unknown): ProviderError {
  if (err instanceof ProviderError) {
    return err;
  }
  const tls = tlsFailureCode(err);
  if (tls) {
    return make('tls', SAFE_MESSAGES.tls, `tls:${tls}`, err);
  }
  for (const e of chain(err)) {
    const code = str(e.code);
    const responseCode = str(e.serverResponseCode)?.toUpperCase() ?? null;
    if (code === 'ETHROTTLE') {
      const retry = typeof e.throttleReset === 'number' ? e.throttleReset : undefined;
      return make('rate_limited', SAFE_MESSAGES.rate_limited, 'imap:ETHROTTLE', err, retry);
    }
    if (e.authenticationFailed === true) {
      return make(
        'auth',
        SAFE_MESSAGES.auth,
        `imap:auth${responseCode ? `:${responseCode}` : ''}`,
        err,
      );
    }
    if (responseCode && IMAP_CODE_CATEGORIES[responseCode]) {
      const category = IMAP_CODE_CATEGORIES[responseCode];
      return make(
        category,
        SAFE_MESSAGES[category],
        `imap:${str(e.responseStatus) ?? 'NO'}:${responseCode}`,
        err,
      );
    }
    if (e.mailboxMissing === true) {
      return make(
        'not_found',
        'The folder no longer exists on the server',
        'imap:mailbox-missing',
        err,
      );
    }
    if (code && NETWORK_CODES.has(code)) {
      return make('transient', SAFE_MESSAGES.transient, `net:${code}`, err);
    }
    const status = str(e.responseStatus);
    if (status === 'BAD') {
      return make('permanent', SAFE_MESSAGES.permanent, 'imap:BAD', err);
    }
    if (status === 'NO') {
      return make('transient', SAFE_MESSAGES.transient, 'imap:NO', err);
    }
  }
  return make('transient', SAFE_MESSAGES.transient, 'imap:unknown', err);
}

/** Classifies an SMTP failure that happened before any message data was transmitted. */
export function smtpError(err: unknown): ProviderError {
  if (err instanceof ProviderError) {
    return err;
  }
  const tls = tlsFailureCode(err);
  if (tls) {
    return make('tls', SAFE_MESSAGES.tls, `tls:${tls}`, err);
  }
  const e = (err ?? {}) as ErrorShape;
  const code = str(e.code);
  const responseCode = typeof e.responseCode === 'number' ? e.responseCode : null;
  if (code === 'EAUTH' || responseCode === 535 || responseCode === 534 || responseCode === 530) {
    if (responseCode !== null && responseCode >= 400 && responseCode < 500) {
      return make('transient', SAFE_MESSAGES.transient, `smtp:${responseCode}`, err);
    }
    return make(
      'auth',
      SAFE_MESSAGES.auth,
      `smtp:auth${responseCode ? `:${responseCode}` : ''}`,
      err,
    );
  }
  if (responseCode !== null) {
    return smtpReplyError(responseCode, err);
  }
  if (
    code === 'ETIMEDOUT' ||
    code === 'ECONNECTION' ||
    code === 'ESOCKET' ||
    (code && NETWORK_CODES.has(code))
  ) {
    return make('transient', SAFE_MESSAGES.transient, `net:${code}`, err);
  }
  return make('transient', SAFE_MESSAGES.transient, `smtp:${code ?? 'unknown'}`, err);
}

/** Category of a definitive SMTP reply. */
export function smtpReplyError(responseCode: number, cause: unknown): ProviderError {
  if (responseCode >= 400 && responseCode < 500) {
    return make(
      'transient',
      'The mail server temporarily refused the message',
      `smtp:${responseCode}`,
      cause,
    );
  }
  if (responseCode === 530 || responseCode === 535) {
    return make('auth', SAFE_MESSAGES.auth, `smtp:${responseCode}`, cause);
  }
  return make('permanent', 'The mail server refused the message', `smtp:${responseCode}`, cause);
}

export { SAFE_MESSAGES };
