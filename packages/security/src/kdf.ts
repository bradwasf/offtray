import { argon2, randomBytes } from 'node:crypto';

/**
 * Argon2id parameters. Defaults follow RFC 9106 section 4, second recommended
 * option ("if much less memory is available"): 64 MiB memory, 3 passes,
 * 4 lanes, 128-bit salt, 256-bit tag. Parameters are stored alongside the
 * salt so they can be raised later without breaking existing keys.
 */
export interface Argon2idParams {
  /** Memory in KiB. */
  memoryKiB: number;
  /** Time cost (passes). */
  passes: number;
  /** Lanes. */
  parallelism: number;
  /** Output length in bytes. */
  tagLength: number;
}

export const ARGON2ID_DEFAULTS: Readonly<Argon2idParams> = Object.freeze({
  memoryKiB: 64 * 1024,
  passes: 3,
  parallelism: 4,
  tagLength: 32,
});

/** Refuse parameters weaker than OWASP's minimum (19 MiB, 2 passes). */
export const ARGON2ID_MINIMUM: Readonly<Pick<Argon2idParams, 'memoryKiB' | 'passes'>> =
  Object.freeze({ memoryKiB: 19 * 1024, passes: 2 });

export const ARGON2_SALT_BYTES = 16;

export function generateKdfSalt(): Buffer {
  return randomBytes(ARGON2_SALT_BYTES);
}

/**
 * Derive a key from a passphrase with Argon2id. Runs on the libuv thread pool.
 * The passphrase is NFC-normalized so the same visible passphrase typed on
 * different keyboards derives the same key.
 */
export async function deriveKeyFromPassphrase(
  passphrase: string,
  salt: Uint8Array,
  params: Argon2idParams = ARGON2ID_DEFAULTS,
): Promise<Buffer> {
  if (passphrase.length === 0) throw new RangeError('passphrase must not be empty');
  if (salt.byteLength < ARGON2_SALT_BYTES) throw new RangeError('salt must be at least 16 bytes');
  if (
    params.memoryKiB < ARGON2ID_MINIMUM.memoryKiB ||
    params.passes < ARGON2ID_MINIMUM.passes ||
    params.parallelism < 1 ||
    params.tagLength < 32
  ) {
    throw new RangeError('Argon2id parameters below the enforced minimum');
  }
  const message = Buffer.from(passphrase.normalize('NFC'), 'utf8');
  try {
    return await new Promise<Buffer>((resolve, reject) => {
      argon2(
        'argon2id',
        {
          message,
          nonce: salt,
          memory: params.memoryKiB,
          passes: params.passes,
          parallelism: params.parallelism,
          tagLength: params.tagLength,
        },
        (err, key) => (err ? reject(err) : resolve(key)),
      );
    });
  } finally {
    message.fill(0);
  }
}
