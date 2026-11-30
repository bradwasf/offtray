/**
 * Outbound TLS policy for provider connections (IMAP and SMTP).
 *
 * - TLS 1.2 minimum, TLS 1.3 preferred (OpenSSL negotiates the highest common version).
 * - Key-exchange preference: hybrid post-quantum X25519MLKEM768, then X25519, then P-256.
 * - Certificate chain and hostname verification are always on. The only trust
 *   customization is an explicitly supplied extra CA bundle (an owner's private server),
 *   which is added to, never substituted for, the system roots.
 *
 * Intended to move to a shared package later; keep it dependency-free.
 */
import tls, { type ConnectionOptions, type PeerCertificate, type TLSSocket } from 'node:tls';
import type { TlsInfo } from '@shm/contracts';

export const TLS_MIN_VERSION = 'TLSv1.2' as const;
export const TLS_MAX_VERSION = 'TLSv1.3' as const;

/** Key-exchange groups in preference order (OpenSSL group list syntax). */
export const TLS_KEY_EXCHANGE_GROUPS = 'X25519MLKEM768:X25519:P-256';

/** Groups that are hybrid post-quantum key exchanges. */
const POST_QUANTUM_GROUPS = new Set(['X25519MLKEM768', 'SECP256R1MLKEM768', 'SECP384R1MLKEM1024']);

/** TLS 1.3 suites, then forward-secret AEAD suites for TLS 1.2 only. */
export const TLS_CIPHERS = [
  'TLS_AES_256_GCM_SHA384',
  'TLS_CHACHA20_POLY1305_SHA256',
  'TLS_AES_128_GCM_SHA256',
  'ECDHE-ECDSA-AES256-GCM-SHA384',
  'ECDHE-RSA-AES256-GCM-SHA384',
  'ECDHE-ECDSA-CHACHA20-POLY1305',
  'ECDHE-RSA-CHACHA20-POLY1305',
  'ECDHE-ECDSA-AES128-GCM-SHA256',
  'ECDHE-RSA-AES128-GCM-SHA256',
].join(':');

export interface TlsPolicyInput {
  /** The configured hostname (or IP literal) the certificate must be valid for. */
  expectedName: string;
  /** Owner-supplied PEM bundle for a private server, added to the system roots. */
  extraCaPem?: string | null;
}

function isIpLiteral(value: string): boolean {
  return /^[\d.]+$/.test(value) || value.includes(':');
}

/**
 * Node TLS options implementing the policy. `servername` (SNI) is set for
 * hostnames; identity is always checked against `expectedName`, whatever host
 * the socket actually connects to (the pre-validated IP address).
 */
export function providerTlsOptions(input: TlsPolicyInput): ConnectionOptions {
  const expectedName = input.expectedName;
  const options: ConnectionOptions = {
    minVersion: TLS_MIN_VERSION,
    maxVersion: TLS_MAX_VERSION,
    ecdhCurve: TLS_KEY_EXCHANGE_GROUPS,
    ciphers: TLS_CIPHERS,
    rejectUnauthorized: true,
    checkServerIdentity: (_host: string, cert: PeerCertificate) =>
      tls.checkServerIdentity(expectedName, cert),
  };
  if (!isIpLiteral(expectedName)) {
    options.servername = expectedName;
  }
  if (input.extraCaPem) {
    options.ca = [...tls.rootCertificates, input.extraCaPem];
  }
  return options;
}

/** Negotiated transport security of a connected TLS socket. */
export function describeTlsSocket(socket: TLSSocket): TlsInfo | null {
  const protocol = socket.getProtocol();
  const cipher = socket.getCipher() as { name?: string; standardName?: string } | null;
  if (!protocol || !cipher) {
    return null;
  }
  const ephemeral = socket.getEphemeralKeyInfo() as { name?: string } | null;
  const group =
    ephemeral && typeof ephemeral.name === 'string' && ephemeral.name ? ephemeral.name : null;
  return {
    protocol,
    cipher: cipher.standardName ?? cipher.name ?? 'unknown',
    keyExchangeGroup: group,
    postQuantum: group !== null && POST_QUANTUM_GROUPS.has(group),
  };
}
