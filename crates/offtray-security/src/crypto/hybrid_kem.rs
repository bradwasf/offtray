//! Hybrid KEM: ML-KEM-768 (FIPS 203) + X25519 (RFC 7748), combined with
//! HKDF-SHA-512, and sealed envelopes to a hybrid recipient.
//!
//! ```text
//! public key  (1217) = 0x01 || ML-KEM-768 encapsulation key ek (1184) || X25519 public key pk_X (32)
//! private key (2433) = 0x01 || ML-KEM-768 decapsulation key dk (2400, FIPS 203 encoding) || X25519 private key (32)
//! ciphertext  (1121) = 0x01 || ML-KEM-768 ciphertext ct_M (1088) || X25519 ephemeral public key ct_X (32)
//!
//! ss_M = ML-KEM-768.Encaps(ek) / Decaps(dk, ct_M)          (32 bytes)
//! ss_X = X25519(eph, pk_X) / X25519(sk_X, ct_X)            (32 bytes; all-zero rejected, RFC 7748 6.1)
//! shared secret (32) = HKDF-SHA-512(
//!     salt = "offtray-hybrid-kem-v1/ML-KEM-768+X25519/HKDF-SHA-512",
//!     IKM  = ss_M || ss_X || ct_X || pk_X || ct_M || ek,
//!     info = "offtray-hybrid-kem-v1 shared secret", L = 32)
//! ```
//!
//! The combiner follows X-Wing (draft-connolly-cfrg-xwing-kem: both shared
//! secrets hashed together with the X25519 ciphertext and public key under a
//! domain-separation label) and the "concatenate, then KDF" dual-PRF
//! combiner of TLS 1.3 hybrid key exchange (draft-ietf-tls-hybrid-design)
//! and HPKE-style key schedules (RFC 9180), with HKDF-SHA-512 as the KDF as
//! the architecture requires. It additionally binds the ML-KEM ciphertext
//! and encapsulation key, which X-Wing omits as an optimisation. Every input
//! has a fixed length, so concatenation is unambiguous. The secret is secure
//! if either ML-KEM-768 or X25519 is.
//!
//! The decapsulation key is AWS-LC's FIPS 203 expanded encoding
//! (`dk_PKE || ek || H(ek) || z`); loading it checks `H(ek)` (FIPS 203
//! 7.3) and takes `ek` from it. A tampered ML-KEM ciphertext does not raise
//! an error (implicit rejection); it yields a different secret, so always use
//! the secret with an AEAD, as [`seal_to_recipient`] does.
//!
//! Sealed envelope:
//!
//! ```text
//! envelope = 0x01 || hybrid ciphertext (1121) || AEAD frame (see aead)
//! AEAD key = the fresh hybrid shared secret
//! AEAD AAD = "offtray-sealed-v1" || 0x00 || 0x01 || hybrid ciphertext || caller AAD
//! ```

use aws_lc_rs::agreement::{self, PrivateKey, UnparsedPublicKey, X25519};
use aws_lc_rs::digest;
use aws_lc_rs::encoding::{AsBigEndian, Curve25519SeedBin};
use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
use zeroize::Zeroizing;

use super::CryptoError;
use super::aead::{AEAD_OVERHEAD, aead_open, aead_seal};
use super::hkdf::hkdf_sha512;
use crate::secret::{Key32, SecretBytes};

const V1: u8 = 0x01;
const MLKEM_EK: usize = 1184;
const MLKEM_DK: usize = 2400;
const MLKEM_CT: usize = 1088;
const X25519_LEN: usize = 32;
/// Offset of `ek` inside the FIPS 203 decapsulation key (after `dk_PKE`).
const DK_EK_OFFSET: usize = 384 * 3;
const DK_HASH_OFFSET: usize = DK_EK_OFFSET + MLKEM_EK;

pub const HYBRID_KEM_PUBLIC_KEY_BYTES: usize = 1 + MLKEM_EK + X25519_LEN;
pub const HYBRID_KEM_PRIVATE_KEY_BYTES: usize = 1 + MLKEM_DK + X25519_LEN;
pub const HYBRID_KEM_CIPHERTEXT_BYTES: usize = 1 + MLKEM_CT + X25519_LEN;
pub const HYBRID_KEM_SHARED_SECRET_BYTES: usize = 32;

const KEM_SALT: &[u8] = b"offtray-hybrid-kem-v1/ML-KEM-768+X25519/HKDF-SHA-512";
const KEM_INFO: &[u8] = b"offtray-hybrid-kem-v1 shared secret";
const SEALED_V1: u8 = 0x01;
const SEALED_LABEL: &[u8] = b"offtray-sealed-v1\0";

/// A hybrid KEM key pair in the documented encodings.
#[derive(Debug, Clone)]
pub struct HybridKemKeyPair {
    /// Safe to publish.
    pub public_key: Vec<u8>,
    /// Secret: keep it in a secret store.
    pub private_key: SecretBytes,
}

impl HybridKemKeyPair {
    pub fn generate() -> Result<Self, CryptoError> {
        let dk = DecapsulationKey::generate(&ML_KEM_768).map_err(|_| CryptoError::Internal)?;
        let ek = dk.encapsulation_key().map_err(|_| CryptoError::Internal)?;
        let ek_bytes = ek.key_bytes().map_err(|_| CryptoError::Internal)?;
        let dk_bytes = dk.key_bytes().map_err(|_| CryptoError::Internal)?;
        let x = PrivateKey::generate(&X25519).map_err(|_| CryptoError::Internal)?;
        let x_pub = x.compute_public_key().map_err(|_| CryptoError::Internal)?;
        let x_priv: Curve25519SeedBin<'static> =
            x.as_be_bytes().map_err(|_| CryptoError::Internal)?;

        let ek_slice: &[u8] = ek_bytes.as_ref();
        let dk_slice: &[u8] = dk_bytes.as_ref();
        let x_priv_slice: &[u8] = x_priv.as_ref();
        let mut public_key = Vec::with_capacity(HYBRID_KEM_PUBLIC_KEY_BYTES);
        public_key.push(V1);
        public_key.extend_from_slice(ek_slice);
        public_key.extend_from_slice(x_pub.as_ref());
        let mut private_key = Vec::with_capacity(HYBRID_KEM_PRIVATE_KEY_BYTES);
        private_key.push(V1);
        private_key.extend_from_slice(dk_slice);
        private_key.extend_from_slice(x_priv_slice);
        if public_key.len() != HYBRID_KEM_PUBLIC_KEY_BYTES
            || private_key.len() != HYBRID_KEM_PRIVATE_KEY_BYTES
        {
            return Err(CryptoError::Internal);
        }
        Ok(Self {
            public_key,
            private_key: SecretBytes::new(private_key),
        })
    }
}

struct ParsedPrivate {
    dk: DecapsulationKey,
    x: PrivateKey,
    /// The encoded public key.
    public: Vec<u8>,
}

fn parse_private(private_key: &[u8]) -> Result<ParsedPrivate, CryptoError> {
    const E: CryptoError = CryptoError::Format("hybrid KEM private key");
    if private_key.len() != HYBRID_KEM_PRIVATE_KEY_BYTES || private_key[0] != V1 {
        return Err(E);
    }
    let dk_bytes = &private_key[1..=MLKEM_DK];
    let x_bytes = &private_key[1 + MLKEM_DK..];
    let ek_bytes = &dk_bytes[DK_EK_OFFSET..DK_HASH_OFFSET];
    let h = digest::digest(&digest::SHA3_256, ek_bytes);
    if h.as_ref() != &dk_bytes[DK_HASH_OFFSET..DK_HASH_OFFSET + 32] {
        return Err(E);
    }
    let dk = DecapsulationKey::new(&ML_KEM_768, dk_bytes).map_err(|_| E)?;
    EncapsulationKey::new(&ML_KEM_768, ek_bytes).map_err(|_| E)?;
    let x = PrivateKey::from_private_key(&X25519, x_bytes).map_err(|_| E)?;
    let x_pub = x.compute_public_key().map_err(|_| E)?;
    let mut public = Vec::with_capacity(HYBRID_KEM_PUBLIC_KEY_BYTES);
    public.push(V1);
    public.extend_from_slice(ek_bytes);
    public.extend_from_slice(x_pub.as_ref());
    Ok(ParsedPrivate { dk, x, public })
}

fn x25519(private: &PrivateKey, peer: &[u8]) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    const E: CryptoError = CryptoError::Format("X25519 share");
    let ss = agreement::agree(private, UnparsedPublicKey::new(&X25519, peer), E, |s| {
        let mut out = Zeroizing::new([0u8; 32]);
        if s.len() != 32 {
            return Err(E);
        }
        out.copy_from_slice(s);
        Ok(out)
    })?;
    // RFC 7748 6.1: an all-zero output means a low-order point.
    if ss.iter().all(|b| *b == 0) {
        return Err(E);
    }
    Ok(ss)
}

fn combine(
    ss_m: &[u8],
    ss_x: &[u8],
    ct_x: &[u8],
    pk_x: &[u8],
    ct_m: &[u8],
    ek: &[u8],
) -> Result<Key32, CryptoError> {
    let mut ikm = Zeroizing::new(Vec::with_capacity(32 + 32 + 32 + 32 + MLKEM_CT + MLKEM_EK));
    for part in [ss_m, ss_x, ct_x, pk_x, ct_m, ek] {
        ikm.extend_from_slice(part);
    }
    let mut out = Zeroizing::new([0u8; 32]);
    hkdf_sha512(KEM_SALT, &ikm, &[KEM_INFO], out.as_mut())?;
    Ok(Key32::from_bytes(*out))
}

/// Encapsulates to `recipient_public_key`. Returns the 32-byte shared secret
/// and the encoded ciphertext to send to the key holder.
pub fn hybrid_encapsulate(recipient_public_key: &[u8]) -> Result<(Key32, Vec<u8>), CryptoError> {
    const E: CryptoError = CryptoError::Format("hybrid KEM public key");
    if recipient_public_key.len() != HYBRID_KEM_PUBLIC_KEY_BYTES || recipient_public_key[0] != V1 {
        return Err(E);
    }
    let ek_bytes = &recipient_public_key[1..=MLKEM_EK];
    let pk_x = &recipient_public_key[1 + MLKEM_EK..];
    let ek = EncapsulationKey::new(&ML_KEM_768, ek_bytes).map_err(|_| E)?;
    let (ct_m, ss_m) = ek.encapsulate().map_err(|_| CryptoError::Internal)?;
    let eph = PrivateKey::generate(&X25519).map_err(|_| CryptoError::Internal)?;
    let ct_x = eph
        .compute_public_key()
        .map_err(|_| CryptoError::Internal)?;
    let ss_x = x25519(&eph, pk_x).map_err(|_| E)?;
    let secret = combine(
        ss_m.as_ref(),
        ss_x.as_ref(),
        ct_x.as_ref(),
        pk_x,
        ct_m.as_ref(),
        ek_bytes,
    )?;
    let mut ct = Vec::with_capacity(HYBRID_KEM_CIPHERTEXT_BYTES);
    ct.push(V1);
    ct.extend_from_slice(ct_m.as_ref());
    ct.extend_from_slice(ct_x.as_ref());
    Ok((secret, ct))
}

/// Recovers the shared secret. A tampered ML-KEM half yields a different
/// secret (implicit rejection); a malformed X25519 half is an error.
pub fn hybrid_decapsulate(private_key: &[u8], ciphertext: &[u8]) -> Result<Key32, CryptoError> {
    let parsed = parse_private(private_key)?;
    decapsulate_parsed(&parsed, ciphertext)
}

fn decapsulate_parsed(parsed: &ParsedPrivate, ciphertext: &[u8]) -> Result<Key32, CryptoError> {
    if ciphertext.len() != HYBRID_KEM_CIPHERTEXT_BYTES || ciphertext[0] != V1 {
        return Err(CryptoError::Format("hybrid KEM ciphertext"));
    }
    let ct_m = &ciphertext[1..=MLKEM_CT];
    let ct_x = &ciphertext[1 + MLKEM_CT..];
    let ss_x = x25519(&parsed.x, ct_x)?;
    let ss_m = parsed
        .dk
        .decapsulate(Ciphertext::from(ct_m))
        .map_err(|_| CryptoError::Format("hybrid KEM ciphertext"))?;
    combine(
        ss_m.as_ref(),
        ss_x.as_ref(),
        ct_x,
        &parsed.public[1 + MLKEM_EK..],
        ct_m,
        &parsed.public[1..=MLKEM_EK],
    )
}

/// The encoded public key of an encoded private key.
pub fn hybrid_kem_public_key_from_private(private_key: &[u8]) -> Result<Vec<u8>, CryptoError> {
    Ok(parse_private(private_key)?.public)
}

fn sealed_aad(kem_ciphertext: &[u8], aad: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(SEALED_LABEL.len() + 1 + kem_ciphertext.len() + aad.len());
    v.extend_from_slice(SEALED_LABEL);
    v.push(SEALED_V1);
    v.extend_from_slice(kem_ciphertext);
    v.extend_from_slice(aad);
    v
}

/// Public-key encryption to a hybrid recipient (backup recipients).
pub fn seal_to_recipient(
    recipient_public_key: &[u8],
    plaintext: &[u8],
    aad: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    let (secret, ct) = hybrid_encapsulate(recipient_public_key)?;
    let frame = aead_seal(secret.expose(), plaintext, &sealed_aad(&ct, aad))?;
    let mut env = Vec::with_capacity(1 + ct.len() + frame.len());
    env.push(SEALED_V1);
    env.extend_from_slice(&ct);
    env.extend_from_slice(&frame);
    Ok(env)
}

/// Opens a [`seal_to_recipient`] envelope. A malformed private key is
/// [`CryptoError::Format`]; anything wrong with the envelope (tampering of
/// either KEM half or the AEAD frame, wrong recipient, wrong AAD) is
/// [`CryptoError::Decrypt`].
pub fn open_from_recipient(
    private_key: &[u8],
    envelope: &[u8],
    aad: &[u8],
) -> Result<SecretBytes, CryptoError> {
    let parsed = parse_private(private_key)?;
    if envelope.len() < 1 + HYBRID_KEM_CIPHERTEXT_BYTES + AEAD_OVERHEAD || envelope[0] != SEALED_V1
    {
        return Err(CryptoError::Decrypt);
    }
    let ct = &envelope[1..=HYBRID_KEM_CIPHERTEXT_BYTES];
    let frame = &envelope[1 + HYBRID_KEM_CIPHERTEXT_BYTES..];
    let secret = decapsulate_parsed(&parsed, ct).map_err(|_| CryptoError::Decrypt)?;
    aead_open(secret.expose(), frame, &sealed_aad(ct, aad))
}
