import {
  createPrivateKey,
  createPublicKey,
  decapsulate,
  diffieHellman,
  encapsulate,
  generateKeyPairSync,
  hkdfSync,
  type KeyObject,
  sign,
  verify,
} from 'node:crypto';
import { aeadOpen, aeadSeal, AeadError } from './aead';

/*
 * Hybrid post-quantum constructions built ONLY from Node/OpenSSL primitives.
 * Nothing here is a new primitive: the KEM combiner follows the X-Wing /
 * HPKE-style pattern (concatenate both shared secrets plus the ciphertext and
 * public-key transcript, then run a standard KDF with a domain-separation
 * label), and the signature is a plain AND-composition of two independent
 * signatures over the same domain-separated message. See README for the wire
 * formats.
 */

export class HybridFormatError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'HybridFormatError';
  }
}

const V1 = 0x01;

/* ------------------------------------------------------------------ KEM */

const MLKEM_PK = 1184;
const MLKEM_SEED = 64;
const MLKEM_CT = 1088;
const X25519_LEN = 32;

export const HYBRID_KEM_PUBLIC_KEY_BYTES = 1 + MLKEM_PK + X25519_LEN; // 1217
export const HYBRID_KEM_PRIVATE_KEY_BYTES = 1 + MLKEM_SEED + X25519_LEN; // 97
export const HYBRID_KEM_CIPHERTEXT_BYTES = 1 + MLKEM_CT + X25519_LEN; // 1121
export const HYBRID_KEM_SHARED_SECRET_BYTES = 32;

const KEM_SALT = Buffer.from('shm-hybrid-kem-v1/ML-KEM-768+X25519/HKDF-SHA-512', 'utf8');
const KEM_INFO = Buffer.from('shm-hybrid-kem-v1 shared secret', 'utf8');

export interface HybridKeyPair {
  /** Encoded public key (see README). Safe to publish. */
  publicKey: Buffer;
  /** Encoded private key. Secret: store it in the secret store. */
  privateKey: Buffer;
}

export function generateHybridKemKeyPair(): HybridKeyPair {
  const mlkem = generateKeyPairSync('ml-kem-768');
  const x = generateKeyPairSync('x25519');
  return {
    publicKey: Buffer.concat([
      Buffer.of(V1),
      mlkem.publicKey.export({ format: 'raw-public' }),
      x.publicKey.export({ format: 'raw-public' }),
    ]),
    privateKey: Buffer.concat([
      Buffer.of(V1),
      mlkem.privateKey.export({ format: 'raw-seed' }),
      x.privateKey.export({ format: 'raw-private' }),
    ]),
  };
}

function parseKemPublic(pub: Uint8Array): { mlkem: KeyObject; x: KeyObject; raw: Buffer } {
  const raw = Buffer.from(pub);
  if (raw.length !== HYBRID_KEM_PUBLIC_KEY_BYTES || raw[0] !== V1) {
    throw new HybridFormatError('invalid hybrid KEM public key');
  }
  try {
    return {
      raw,
      mlkem: createPublicKey({
        key: raw.subarray(1, 1 + MLKEM_PK),
        format: 'raw-public',
        asymmetricKeyType: 'ml-kem-768',
      }),
      x: createPublicKey({
        key: raw.subarray(1 + MLKEM_PK),
        format: 'raw-public',
        asymmetricKeyType: 'x25519',
      }),
    };
  } catch {
    throw new HybridFormatError('invalid hybrid KEM public key');
  }
}

function parseKemPrivate(priv: Uint8Array): { mlkem: KeyObject; x: KeyObject; publicRaw: Buffer } {
  const raw = Buffer.from(priv);
  if (raw.length !== HYBRID_KEM_PRIVATE_KEY_BYTES || raw[0] !== V1) {
    throw new HybridFormatError('invalid hybrid KEM private key');
  }
  try {
    const mlkem = createPrivateKey({
      key: raw.subarray(1, 1 + MLKEM_SEED),
      format: 'raw-seed',
      asymmetricKeyType: 'ml-kem-768',
    });
    const x = createPrivateKey({
      key: raw.subarray(1 + MLKEM_SEED),
      format: 'raw-private',
      asymmetricKeyType: 'x25519',
    });
    const publicRaw = Buffer.concat([
      Buffer.of(V1),
      createPublicKey(mlkem).export({ format: 'raw-public' }),
      createPublicKey(x).export({ format: 'raw-public' }),
    ]);
    return { mlkem, x, publicRaw };
  } catch {
    throw new HybridFormatError('invalid hybrid KEM private key');
  }
}

function combine(
  ssM: Buffer,
  ssX: Buffer,
  ctM: Buffer,
  ctX: Buffer,
  pkM: Buffer,
  pkX: Buffer,
): Buffer {
  // RFC 7748 section 6.1: reject an all-zero X25519 output (low-order point).
  if (ssX.every((b) => b === 0)) throw new HybridFormatError('invalid X25519 share');
  // All inputs are fixed-length, so plain concatenation is unambiguous.
  const ikm = Buffer.concat([ssM, ssX, ctX, pkX, ctM, pkM]);
  const out = Buffer.from(hkdfSync('sha512', ikm, KEM_SALT, KEM_INFO, 32));
  ikm.fill(0);
  return out;
}

export interface HybridEncapsulation {
  /** 32-byte shared secret. Use it as a key directly (e.g. for `aeadSeal`) or derive from it. */
  sharedSecret: Buffer;
  /** Encoded hybrid ciphertext to send to the key holder. */
  ciphertext: Buffer;
}

export function hybridEncapsulate(recipientPublicKey: Uint8Array): HybridEncapsulation {
  const pub = parseKemPublic(recipientPublicKey);
  const { sharedKey: ssM, ciphertext: ctM } = encapsulate(pub.mlkem);
  const eph = generateKeyPairSync('x25519');
  const ssX = diffieHellman({ privateKey: eph.privateKey, publicKey: pub.x });
  const ctX = eph.publicKey.export({ format: 'raw-public' });
  const sharedSecret = combine(
    ssM,
    ssX,
    ctM,
    ctX,
    pub.raw.subarray(1, 1 + MLKEM_PK),
    pub.raw.subarray(1 + MLKEM_PK),
  );
  ssM.fill(0);
  ssX.fill(0);
  return { sharedSecret, ciphertext: Buffer.concat([Buffer.of(V1), ctM, ctX]) };
}

/**
 * Recover the shared secret. A tampered ML-KEM ciphertext yields a different
 * (implicitly rejected) secret rather than an error, so callers must use the
 * secret with an authenticated cipher, as `openFromRecipient` does.
 */
export function hybridDecapsulate(privateKey: Uint8Array, ciphertext: Uint8Array): Buffer {
  const priv = parseKemPrivate(privateKey);
  const ct = Buffer.from(ciphertext);
  if (ct.length !== HYBRID_KEM_CIPHERTEXT_BYTES || ct[0] !== V1) {
    throw new HybridFormatError('invalid hybrid KEM ciphertext');
  }
  const ctM = ct.subarray(1, 1 + MLKEM_CT);
  const ctX = ct.subarray(1 + MLKEM_CT);
  let ssX: Buffer;
  try {
    ssX = diffieHellman({
      privateKey: priv.x,
      publicKey: createPublicKey({ key: ctX, format: 'raw-public', asymmetricKeyType: 'x25519' }),
    });
  } catch {
    throw new HybridFormatError('invalid X25519 share');
  }
  const ssM = decapsulate(priv.mlkem, ctM);
  const out = combine(
    ssM,
    ssX,
    ctM,
    ctX,
    priv.publicRaw.subarray(1, 1 + MLKEM_PK),
    priv.publicRaw.subarray(1 + MLKEM_PK),
  );
  ssM.fill(0);
  ssX.fill(0);
  return out;
}

/** Derive the public key from an encoded private key. */
export function hybridKemPublicKeyFromPrivate(privateKey: Uint8Array): Buffer {
  return parseKemPrivate(privateKey).publicRaw;
}

const SEALED_V1 = 0x01;
const SEALED_LABEL = Buffer.from('shm-sealed-v1\0', 'utf8');

/**
 * Public-key encryption to a hybrid recipient (backup recipients):
 *   envelope = 0x01 || hybrid KEM ciphertext (1121 bytes) || AEAD frame
 * The AEAD key is the fresh hybrid shared secret; its AAD binds the envelope
 * label, version, KEM ciphertext and the caller's AAD.
 */
export function sealToRecipient(
  recipientPublicKey: Uint8Array,
  plaintext: Uint8Array,
  aad?: Uint8Array,
): Buffer {
  const { sharedSecret, ciphertext } = hybridEncapsulate(recipientPublicKey);
  try {
    const frame = aeadSeal(sharedSecret, plaintext, sealedAad(ciphertext, aad));
    return Buffer.concat([Buffer.of(SEALED_V1), ciphertext, frame]);
  } finally {
    sharedSecret.fill(0);
  }
}

/** Throws `AeadError` (tampering, wrong key, wrong AAD) or `HybridFormatError` (malformed input). */
export function openFromRecipient(
  privateKey: Uint8Array,
  envelope: Uint8Array,
  aad?: Uint8Array,
): Buffer {
  const env = Buffer.from(envelope);
  if (env.length < 1 + HYBRID_KEM_CIPHERTEXT_BYTES + 29 || env[0] !== SEALED_V1) {
    throw new HybridFormatError('invalid sealed envelope');
  }
  const ct = env.subarray(1, 1 + HYBRID_KEM_CIPHERTEXT_BYTES);
  const frame = env.subarray(1 + HYBRID_KEM_CIPHERTEXT_BYTES);
  let secret: Buffer;
  try {
    secret = hybridDecapsulate(privateKey, ct);
  } catch (e) {
    if (e instanceof HybridFormatError && e.message.includes('private key')) throw e;
    throw new AeadError();
  }
  try {
    return aeadOpen(secret, frame, sealedAad(ct, aad));
  } finally {
    secret.fill(0);
  }
}

function sealedAad(kemCiphertext: Buffer, aad: Uint8Array | undefined): Buffer {
  return Buffer.concat([SEALED_LABEL, Buffer.of(SEALED_V1), kemCiphertext, aad ?? Buffer.alloc(0)]);
}

/* ------------------------------------------------------------ signatures */

const ED_PK = 32;
const ED_SK = 32;
const ED_SIG = 64;
const MLDSA_PK = 1952;
const MLDSA_SEED = 32;
const MLDSA_SIG = 3309;

export const HYBRID_SIG_PUBLIC_KEY_BYTES = 1 + ED_PK + MLDSA_PK; // 1985
export const HYBRID_SIG_PRIVATE_KEY_BYTES = 1 + ED_SK + MLDSA_SEED; // 65
export const HYBRID_SIGNATURE_BYTES = 1 + ED_SIG + MLDSA_SIG; // 3374

const SIG_LABEL = Buffer.from('shm-hybrid-sig-v1/Ed25519+ML-DSA-65', 'utf8');

export function generateHybridSigningKeyPair(): HybridKeyPair {
  const ed = generateKeyPairSync('ed25519');
  const ml = generateKeyPairSync('ml-dsa-65');
  return {
    publicKey: Buffer.concat([
      Buffer.of(V1),
      ed.publicKey.export({ format: 'raw-public' }),
      ml.publicKey.export({ format: 'raw-public' }),
    ]),
    privateKey: Buffer.concat([
      Buffer.of(V1),
      ed.privateKey.export({ format: 'raw-private' }),
      ml.privateKey.export({ format: 'raw-seed' }),
    ]),
  };
}

/** The message both algorithms sign: label || 0x00 || len(context) (1 byte) || context || message. */
function signedMessage(message: Uint8Array, context: string): Buffer {
  const ctx = Buffer.from(context, 'utf8');
  if (ctx.length > 255) throw new RangeError('signature context must be at most 255 bytes');
  return Buffer.concat([SIG_LABEL, Buffer.of(0, ctx.length), ctx, message]);
}

/**
 * Sign with Ed25519 AND ML-DSA-65 over the same domain-separated message.
 * `context` separates uses (e.g. "update-manifest", "backup-manifest").
 */
export function hybridSign(privateKey: Uint8Array, message: Uint8Array, context: string): Buffer {
  const raw = Buffer.from(privateKey);
  if (raw.length !== HYBRID_SIG_PRIVATE_KEY_BYTES || raw[0] !== V1) {
    throw new HybridFormatError('invalid hybrid signing key');
  }
  const ed = createPrivateKey({
    key: raw.subarray(1, 1 + ED_SK),
    format: 'raw-private',
    asymmetricKeyType: 'ed25519',
  });
  const ml = createPrivateKey({
    key: raw.subarray(1 + ED_SK),
    format: 'raw-seed',
    asymmetricKeyType: 'ml-dsa-65',
  });
  const m = signedMessage(message, context);
  return Buffer.concat([Buffer.of(V1), sign(null, m, ed), sign(null, m, ml)]);
}

/** True only if the encoding is exact and BOTH signatures verify. Never throws on bad input. */
export function hybridVerify(
  publicKey: Uint8Array,
  message: Uint8Array,
  signature: Uint8Array,
  context: string,
): boolean {
  const pk = Buffer.from(publicKey);
  const sig = Buffer.from(signature);
  if (pk.length !== HYBRID_SIG_PUBLIC_KEY_BYTES || pk[0] !== V1) return false;
  if (sig.length !== HYBRID_SIGNATURE_BYTES || sig[0] !== V1) return false;
  try {
    const m = signedMessage(message, context);
    const ed = createPublicKey({
      key: pk.subarray(1, 1 + ED_PK),
      format: 'raw-public',
      asymmetricKeyType: 'ed25519',
    });
    const ml = createPublicKey({
      key: pk.subarray(1 + ED_PK),
      format: 'raw-public',
      asymmetricKeyType: 'ml-dsa-65',
    });
    const edOk = verify(null, m, ed, sig.subarray(1, 1 + ED_SIG));
    const mlOk = verify(null, m, ml, sig.subarray(1 + ED_SIG));
    return edOk && mlOk;
  } catch {
    return false;
  }
}

export function hybridSigningPublicKeyFromPrivate(privateKey: Uint8Array): Buffer {
  const raw = Buffer.from(privateKey);
  if (raw.length !== HYBRID_SIG_PRIVATE_KEY_BYTES || raw[0] !== V1) {
    throw new HybridFormatError('invalid hybrid signing key');
  }
  const ed = createPrivateKey({
    key: raw.subarray(1, 1 + ED_SK),
    format: 'raw-private',
    asymmetricKeyType: 'ed25519',
  });
  const ml = createPrivateKey({
    key: raw.subarray(1 + ED_SK),
    format: 'raw-seed',
    asymmetricKeyType: 'ml-dsa-65',
  });
  return Buffer.concat([
    Buffer.of(V1),
    createPublicKey(ed).export({ format: 'raw-public' }),
    createPublicKey(ml).export({ format: 'raw-public' }),
  ]);
}
