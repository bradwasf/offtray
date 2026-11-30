import { createCipheriv, createDecipheriv, randomBytes } from 'node:crypto';

/**
 * AES-256-GCM with a versioned frame.
 *
 *   frame = version (1 byte, 0x01) || nonce (12 bytes, random) || ciphertext || tag (16 bytes)
 *
 * The GCM additional data is `"shm-aead-v1" || 0x00 || version || caller AAD`,
 * so the version byte and the caller's context are both authenticated.
 * Random 96-bit nonces are safe for up to 2^32 messages per key (NIST SP 800-38D);
 * every key in this project encrypts far fewer than that.
 */
export const AEAD_VERSION = 0x01;
const NONCE_BYTES = 12;
const TAG_BYTES = 16;
const KEY_BYTES = 32;
const AAD_PREFIX = Buffer.from('shm-aead-v1\0', 'utf8');

export class AeadError extends Error {
  constructor(message = 'decryption failed') {
    super(message);
    this.name = 'AeadError';
  }
}

function checkKey(key: Uint8Array): void {
  if (key.byteLength !== KEY_BYTES) throw new RangeError('AEAD key must be 32 bytes');
}

function fullAad(aad: Uint8Array | undefined): Buffer {
  return Buffer.concat([AAD_PREFIX, Buffer.of(AEAD_VERSION), aad ?? Buffer.alloc(0)]);
}

export function aeadSeal(key: Uint8Array, plaintext: Uint8Array, aad?: Uint8Array): Buffer {
  checkKey(key);
  const nonce = randomBytes(NONCE_BYTES);
  const cipher = createCipheriv('aes-256-gcm', key, nonce, { authTagLength: TAG_BYTES });
  cipher.setAAD(fullAad(aad));
  const body = Buffer.concat([cipher.update(plaintext), cipher.final()]);
  return Buffer.concat([Buffer.of(AEAD_VERSION), nonce, body, cipher.getAuthTag()]);
}

/** Throws `AeadError` on any tampering, wrong key, wrong AAD, unknown version or truncation. */
export function aeadOpen(key: Uint8Array, frame: Uint8Array, aad?: Uint8Array): Buffer {
  checkKey(key);
  const buf = Buffer.from(frame.buffer, frame.byteOffset, frame.byteLength);
  if (buf.length < 1 + NONCE_BYTES + TAG_BYTES) throw new AeadError('frame too short');
  if (buf[0] !== AEAD_VERSION) throw new AeadError('unsupported frame version');
  const nonce = buf.subarray(1, 1 + NONCE_BYTES);
  const tag = buf.subarray(buf.length - TAG_BYTES);
  const body = buf.subarray(1 + NONCE_BYTES, buf.length - TAG_BYTES);
  const decipher = createDecipheriv('aes-256-gcm', key, nonce, { authTagLength: TAG_BYTES });
  decipher.setAAD(fullAad(aad));
  decipher.setAuthTag(tag);
  try {
    return Buffer.concat([decipher.update(body), decipher.final()]);
  } catch {
    throw new AeadError();
  }
}
