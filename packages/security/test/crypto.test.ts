import { randomBytes } from 'node:crypto';
import { describe, expect, it } from 'vitest';
import {
  aeadOpen,
  aeadSeal,
  AeadError,
  ARGON2ID_DEFAULTS,
  deriveKeyFromPassphrase,
  generateHybridKemKeyPair,
  generateHybridSigningKeyPair,
  generateKdfSalt,
  HYBRID_KEM_CIPHERTEXT_BYTES,
  HYBRID_KEM_PRIVATE_KEY_BYTES,
  HYBRID_KEM_PUBLIC_KEY_BYTES,
  HYBRID_SIGNATURE_BYTES,
  hybridDecapsulate,
  hybridEncapsulate,
  hybridKemPublicKeyFromPrivate,
  hybridSign,
  hybridSigningPublicKeyFromPrivate,
  hybridVerify,
  openFromRecipient,
  redact,
  REDACTED,
  sealToRecipient,
} from '../src';

const flip = (buf: Buffer, index: number): Buffer => {
  const copy = Buffer.from(buf);
  copy[index] = (copy[index] ?? 0) ^ 0x01;
  return copy;
};

describe('AEAD (AES-256-GCM, versioned frame)', () => {
  const key = randomBytes(32);
  const pt = Buffer.from('synthetic plaintext for tests');
  const aad = Buffer.from('context-a');

  it('round-trips and uses a fresh nonce each time', () => {
    const a = aeadSeal(key, pt, aad);
    const b = aeadSeal(key, pt, aad);
    expect(a[0]).toBe(1);
    expect(a.subarray(1, 13).equals(b.subarray(1, 13))).toBe(false);
    expect(a.equals(b)).toBe(false);
    expect(aeadOpen(key, a, aad).equals(pt)).toBe(true);
    expect(a.length).toBe(1 + 12 + pt.length + 16);
  });

  it('rejects tampering anywhere in the frame', () => {
    const frame = aeadSeal(key, pt, aad);
    for (const i of [0, 1, 12, 13, 20, frame.length - 1]) {
      expect(() => aeadOpen(key, flip(frame, i), aad)).toThrow(AeadError);
    }
    expect(() => aeadOpen(key, frame.subarray(0, frame.length - 1), aad)).toThrow(AeadError);
    expect(() => aeadOpen(key, frame.subarray(0, 10), aad)).toThrow(AeadError);
  });

  it('rejects a wrong key, wrong AAD, or missing AAD', () => {
    const frame = aeadSeal(key, pt, aad);
    expect(() => aeadOpen(randomBytes(32), frame, aad)).toThrow(AeadError);
    expect(() => aeadOpen(key, frame, Buffer.from('context-b'))).toThrow(AeadError);
    expect(() => aeadOpen(key, frame)).toThrow(AeadError);
  });

  it('rejects a reused/transplanted nonce from another frame', () => {
    const a = aeadSeal(key, pt, aad);
    const b = aeadSeal(key, pt, aad);
    const spliced = Buffer.concat([a.subarray(0, 13), b.subarray(13)]);
    expect(() => aeadOpen(key, spliced, aad)).toThrow(AeadError);
  });

  it('refuses bad key sizes', () => {
    expect(() => aeadSeal(randomBytes(16), pt)).toThrow(RangeError);
  });
});

describe('hybrid KEM (ML-KEM-768 + X25519, HKDF-SHA-512)', () => {
  const kp = generateHybridKemKeyPair();

  it('has the documented sizes and round-trips', () => {
    expect(kp.publicKey.length).toBe(HYBRID_KEM_PUBLIC_KEY_BYTES);
    expect(kp.privateKey.length).toBe(HYBRID_KEM_PRIVATE_KEY_BYTES);
    expect(hybridKemPublicKeyFromPrivate(kp.privateKey).equals(kp.publicKey)).toBe(true);
    const enc = hybridEncapsulate(kp.publicKey);
    expect(enc.ciphertext.length).toBe(HYBRID_KEM_CIPHERTEXT_BYTES);
    expect(enc.sharedSecret.length).toBe(32);
    expect(hybridDecapsulate(kp.privateKey, enc.ciphertext).equals(enc.sharedSecret)).toBe(true);
    const enc2 = hybridEncapsulate(kp.publicKey);
    expect(enc2.sharedSecret.equals(enc.sharedSecret)).toBe(false);
  });

  it('a tampered ML-KEM half changes the secret', () => {
    const enc = hybridEncapsulate(kp.publicKey);
    const ss = hybridDecapsulate(kp.privateKey, flip(enc.ciphertext, 5));
    expect(ss.equals(enc.sharedSecret)).toBe(false);
  });

  it('a tampered X25519 half changes the secret', () => {
    const enc = hybridEncapsulate(kp.publicKey);
    const ss = hybridDecapsulate(kp.privateKey, flip(enc.ciphertext, 1 + 1088 + 3));
    expect(ss.equals(enc.sharedSecret)).toBe(false);
  });

  it('another recipient derives a different secret', () => {
    const other = generateHybridKemKeyPair();
    const enc = hybridEncapsulate(kp.publicKey);
    expect(hybridDecapsulate(other.privateKey, enc.ciphertext).equals(enc.sharedSecret)).toBe(
      false,
    );
  });

  it('rejects malformed keys and ciphertexts', () => {
    expect(() => hybridEncapsulate(kp.publicKey.subarray(1))).toThrow();
    expect(() => hybridEncapsulate(flip(kp.publicKey, 0))).toThrow();
    const enc = hybridEncapsulate(kp.publicKey);
    expect(() => hybridDecapsulate(kp.privateKey, enc.ciphertext.subarray(0, 100))).toThrow();
    // All-zero X25519 share (low-order point) is refused.
    const zeroShare = Buffer.from(enc.ciphertext);
    zeroShare.fill(0, 1 + 1088);
    expect(() => hybridDecapsulate(kp.privateKey, zeroShare)).toThrow();
  });

  it('sealToRecipient / openFromRecipient round-trip and fail closed on tampering', () => {
    const msg = Buffer.from('synthetic backup manifest');
    const env = sealToRecipient(kp.publicKey, msg, Buffer.from('backup-v1'));
    expect(openFromRecipient(kp.privateKey, env, Buffer.from('backup-v1')).equals(msg)).toBe(true);
    expect(() => openFromRecipient(kp.privateKey, env, Buffer.from('backup-v2'))).toThrow(
      AeadError,
    );
    expect(() => openFromRecipient(kp.privateKey, flip(env, 1 + 10))).toThrow(AeadError); // ML-KEM ct
    expect(() =>
      openFromRecipient(kp.privateKey, flip(env, 1 + 1088 + 5), Buffer.from('backup-v1')),
    ).toThrow(AeadError); // X25519 share
    expect(() =>
      openFromRecipient(kp.privateKey, flip(env, env.length - 3), Buffer.from('backup-v1')),
    ).toThrow(AeadError); // AEAD body
    expect(() =>
      openFromRecipient(generateHybridKemKeyPair().privateKey, env, Buffer.from('backup-v1')),
    ).toThrow(AeadError);
    expect(env.includes(msg)).toBe(false);
  });
});

describe('hybrid signatures (Ed25519 AND ML-DSA-65)', () => {
  const kp = generateHybridSigningKeyPair();
  const msg = Buffer.from('synthetic update manifest v1');
  const sig = hybridSign(kp.privateKey, msg, 'update-manifest');

  it('verifies with the documented size', () => {
    expect(sig.length).toBe(HYBRID_SIGNATURE_BYTES);
    expect(hybridSigningPublicKeyFromPrivate(kp.privateKey).equals(kp.publicKey)).toBe(true);
    expect(hybridVerify(kp.publicKey, msg, sig, 'update-manifest')).toBe(true);
  });

  it('fails if the Ed25519 half is tampered', () => {
    expect(hybridVerify(kp.publicKey, msg, flip(sig, 1 + 10), 'update-manifest')).toBe(false);
  });

  it('fails if the ML-DSA-65 half is tampered', () => {
    expect(hybridVerify(kp.publicKey, msg, flip(sig, 1 + 64 + 100), 'update-manifest')).toBe(false);
  });

  it('fails if either half is swapped for a valid signature from another key', () => {
    const other = generateHybridSigningKeyPair();
    const otherSig = hybridSign(other.privateKey, msg, 'update-manifest');
    const edSwapped = Buffer.concat([
      sig.subarray(0, 1),
      otherSig.subarray(1, 65),
      sig.subarray(65),
    ]);
    const mlSwapped = Buffer.concat([sig.subarray(0, 65), otherSig.subarray(65)]);
    expect(hybridVerify(kp.publicKey, msg, edSwapped, 'update-manifest')).toBe(false);
    expect(hybridVerify(kp.publicKey, msg, mlSwapped, 'update-manifest')).toBe(false);
  });

  it('fails for a different message, context, key, version or length', () => {
    expect(hybridVerify(kp.publicKey, Buffer.from('other'), sig, 'update-manifest')).toBe(false);
    expect(hybridVerify(kp.publicKey, msg, sig, 'backup-manifest')).toBe(false);
    expect(
      hybridVerify(generateHybridSigningKeyPair().publicKey, msg, sig, 'update-manifest'),
    ).toBe(false);
    expect(hybridVerify(kp.publicKey, msg, flip(sig, 0), 'update-manifest')).toBe(false);
    expect(hybridVerify(kp.publicKey, msg, sig.subarray(0, -1), 'update-manifest')).toBe(false);
    expect(hybridVerify(kp.publicKey.subarray(1), msg, sig, 'update-manifest')).toBe(false);
  });
});

describe('Argon2id', () => {
  it('derives a deterministic 256-bit key with the documented defaults', async () => {
    const salt = generateKdfSalt();
    const a = await deriveKeyFromPassphrase('correct horse battery staple', salt);
    const b = await deriveKeyFromPassphrase('correct horse battery staple', salt);
    const c = await deriveKeyFromPassphrase('correct horse battery stapl', salt);
    expect(a.length).toBe(32);
    expect(a.equals(b)).toBe(true);
    expect(a.equals(c)).toBe(false);
    expect(ARGON2ID_DEFAULTS).toEqual({
      memoryKiB: 65536,
      passes: 3,
      parallelism: 4,
      tagLength: 32,
    });
  });

  it('normalizes Unicode and refuses weak parameters', async () => {
    const salt = generateKdfSalt();
    const composed = await deriveKeyFromPassphrase('café', salt);
    const decomposed = await deriveKeyFromPassphrase('café', salt);
    expect(composed.equals(decomposed)).toBe(true);
    await expect(
      deriveKeyFromPassphrase('x', salt, { ...ARGON2ID_DEFAULTS, memoryKiB: 1024 }),
    ).rejects.toThrow();
    await expect(deriveKeyFromPassphrase('x', Buffer.alloc(8))).rejects.toThrow();
    await expect(deriveKeyFromPassphrase('', salt)).rejects.toThrow();
  });
});

describe('redact', () => {
  it('removes secrets from nested objects and strings', () => {
    const input = {
      req: {
        headers: {
          Cookie: 'shm_session=abc',
          authorization: 'Bearer abc.def',
          'X-CSRF-Token': 'csrf',
          accept: 'text/html',
        },
      },
      account: { password: 'pw', refresh_token: 'rt', alias: 'acct-1' },
      note: 'failed with Bearer abcdef123',
      list: [{ accessToken: 'x' }],
    };
    const out = redact(input);
    const text = JSON.stringify(out);
    for (const secret of [
      'shm_session=abc',
      'abc.def',
      '"csrf"',
      '"pw"',
      '"rt"',
      'abcdef123',
      '"x"',
    ]) {
      expect(text).not.toContain(secret);
    }
    expect(out.req.headers.accept).toBe('text/html');
    expect(out.account.alias).toBe('acct-1');
    expect(out.account.password).toBe(REDACTED);
    expect(input.account.password).toBe('pw');
  });

  it('survives cycles and errors', () => {
    const a: Record<string, unknown> = { token: 't' };
    a.self = a;
    expect(() => redact(a)).not.toThrow();
    const err = Object.assign(new Error('boom'), { password: 'p' });
    expect(JSON.stringify(redact(err))).not.toContain('"p"');
  });
});
