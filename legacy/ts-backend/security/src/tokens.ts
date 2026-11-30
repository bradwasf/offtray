import { createHash, createHmac, randomBytes, timingSafeEqual } from 'node:crypto';

/** Milliseconds since the epoch. Injected everywhere time matters so tests are deterministic. */
export type Clock = () => number;

export const systemClock: Clock = () => Date.now();

const BASE64URL = /^[A-Za-z0-9_-]+$/;

/** Cryptographically random token, base64url without padding. Default 32 bytes = 256 bits. */
export function randomToken(bytes = 32): string {
  if (!Number.isInteger(bytes) || bytes < 16 || bytes > 1024) {
    throw new RangeError('randomToken: bytes must be an integer between 16 and 1024');
  }
  return randomBytes(bytes).toString('base64url');
}

/** True when the string looks like a base64url token of plausible length. Cheap pre-filter before hashing. */
export function isWellFormedToken(value: unknown, maxLength = 512): value is string {
  return (
    typeof value === 'string' &&
    value.length >= 16 &&
    value.length <= maxLength &&
    BASE64URL.test(value)
  );
}

/**
 * Constant-time string comparison. Both inputs are hashed to a fixed length
 * first so neither the content nor the length of the expected value leaks
 * through timing.
 */
export function constantTimeEqual(a: string | Uint8Array, b: string | Uint8Array): boolean {
  const ha = createHash('sha384').update(a).digest();
  const hb = createHash('sha384').update(b).digest();
  // Compare digests in constant time, then confirm exact equality of lengths
  // (a SHA-384 collision is not a realistic concern; this keeps the semantics exact).
  return timingSafeEqual(ha, hb) && byteLength(a) === byteLength(b);
}

function byteLength(v: string | Uint8Array): number {
  return typeof v === 'string' ? Buffer.byteLength(v, 'utf8') : v.byteLength;
}

/** SHA-384 of a token, base64url. What the database stores instead of a session token. */
export function hashToken(token: string): string {
  return createHash('sha384').update(token, 'utf8').digest('base64url');
}

/** HMAC-SHA-512, base64url. */
export function hmacSha512(key: Uint8Array, ...parts: Array<string | Uint8Array>): string {
  const h = createHmac('sha512', key);
  for (const p of parts) {
    // Length-prefix every part so ("ab","c") and ("a","bc") never collide.
    const buf = typeof p === 'string' ? Buffer.from(p, 'utf8') : Buffer.from(p);
    const len = Buffer.alloc(4);
    len.writeUInt32BE(buf.length);
    h.update(len).update(buf);
  }
  return h.digest('base64url');
}
