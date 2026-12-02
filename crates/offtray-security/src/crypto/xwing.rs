//! X-Wing, the hybrid post-quantum KEM of draft-connolly-cfrg-xwing-kem-10
//! (ML-KEM-768 + X25519 with a SHA3-256 combiner), on AWS-LC.
//!
//! ```text
//! public key (encapsulation key, 1216) = pk_M (ML-KEM-768 ek, 1184) || pk_X (X25519, 32)
//! ciphertext                    (1120) = ct_M (ML-KEM-768 ct, 1088) || ct_X (X25519 ephemeral public key, 32)
//! shared secret                   (32) = SHA3-256(ss_M || ss_X || ct_X || pk_X || XWingLabel)
//! XWingLabel                     (6)  = 5c 2e 2f 2f 5e 5c   ("\./" "/^\")
//! ```
//!
//! Public keys, ciphertexts and shared secrets are exactly the draft's, so
//! any X-Wing implementation can encrypt to an Offtray recipient key, and the
//! draft's test vectors check decapsulation (see `tests/xwing.rs`).
//!
//! # Private key encoding (one deliberate difference)
//!
//! The draft's private key is a 32-byte seed expanded with SHAKE256 into the
//! ML-KEM `KeyGen_internal(d, z)` inputs and the X25519 scalar. AWS-LC's
//! Rust API (aws-lc-rs 1.19) offers neither seeded ML-KEM key generation
//! nor SHAKE256, so this module stores the **expanded** decapsulation key,
//! which the draft allows an implementation to keep (section 5.5.1):
//!
//! ```text
//! expanded private key (2432) = sk_M (ML-KEM-768 dk, FIPS 203 encoding, 2400) || sk_X (X25519 scalar, 32)
//! ```
//!
//! Keys come from AWS-LC's randomized ML-KEM-768 and X25519 key generation,
//! which produce the same distribution as the seeded variant. The expanded
//! key never leaves this implementation (the draft forbids transmitting it
//! between implementations because the MAL-BIND-K-PK / K-CT binding
//! properties then do not hold); Offtray stores it only inside a
//! passphrase-sealed key file. Loading checks `H(ek)` inside `sk_M`
//! (FIPS 203 section 7.3) and derives `pk_X` from `sk_X`.
//!
//! AWS-LC's X25519 refuses an all-zero shared secret (a low-order point);
//! X-Wing does not require that check, so such a ciphertext is an error
//! here instead of a value. Honest ciphertexts are unaffected.

use aws_lc_rs::agreement::{self, PrivateKey, UnparsedPublicKey, X25519};
use aws_lc_rs::digest;
use aws_lc_rs::encoding::{AsBigEndian, Curve25519SeedBin};
use aws_lc_rs::kem::{Ciphertext, DecapsulationKey, EncapsulationKey, ML_KEM_768};
use zeroize::Zeroizing;

use super::CryptoError;
use crate::secret::{Key32, SecretBytes};

const MLKEM_EK: usize = 1184;
const MLKEM_DK: usize = 2400;
const MLKEM_CT: usize = 1088;
const X25519_LEN: usize = 32;
/// Offset of `ek` inside the FIPS 203 decapsulation key (after `dk_PKE`).
const DK_EK_OFFSET: usize = 384 * 3;
const DK_HASH_OFFSET: usize = DK_EK_OFFSET + MLKEM_EK;

/// `XWingLabel` of the draft (section 5.3).
pub const XWING_LABEL: [u8; 6] = [0x5c, 0x2e, 0x2f, 0x2f, 0x5e, 0x5c];
pub const XWING_PUBLIC_KEY_BYTES: usize = MLKEM_EK + X25519_LEN;
pub const XWING_CIPHERTEXT_BYTES: usize = MLKEM_CT + X25519_LEN;
pub const XWING_EXPANDED_PRIVATE_KEY_BYTES: usize = MLKEM_DK + X25519_LEN;
pub const XWING_SHARED_SECRET_BYTES: usize = 32;

/// An X-Wing key pair: the 1216-byte public key and the expanded private
/// key (see the module documentation).
#[derive(Debug, Clone)]
pub struct XWingKeyPair {
    /// Safe to publish.
    pub public_key: Vec<u8>,
    /// Secret: store it only sealed (see `key_file`).
    pub private_key: SecretBytes,
}

impl XWingKeyPair {
    pub fn generate() -> Result<Self, CryptoError> {
        let dk = DecapsulationKey::generate(&ML_KEM_768).map_err(|_| CryptoError::Internal)?;
        let dk_bytes = dk.key_bytes().map_err(|_| CryptoError::Internal)?;
        let x = PrivateKey::generate(&X25519).map_err(|_| CryptoError::Internal)?;
        let x_priv: Curve25519SeedBin<'static> =
            x.as_be_bytes().map_err(|_| CryptoError::Internal)?;
        let dk_slice: &[u8] = dk_bytes.as_ref();
        let x_slice: &[u8] = x_priv.as_ref();
        let mut private_key = Zeroizing::new(Vec::with_capacity(XWING_EXPANDED_PRIVATE_KEY_BYTES));
        private_key.extend_from_slice(dk_slice);
        private_key.extend_from_slice(x_slice);
        let public_key = xwing_public_key_from_private(&private_key)?;
        Ok(Self {
            public_key,
            private_key: SecretBytes::new(private_key.to_vec()),
        })
    }
}

/// A loaded expanded private key.
pub struct XWingPrivateKey {
    dk: DecapsulationKey,
    x: PrivateKey,
    public: Vec<u8>,
}

impl std::fmt::Debug for XWingPrivateKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("XWingPrivateKey(<redacted>)")
    }
}

impl XWingPrivateKey {
    /// Parses and checks an expanded private key.
    pub fn from_expanded(expanded: &[u8]) -> Result<Self, CryptoError> {
        const E: CryptoError = CryptoError::Format("X-Wing private key");
        if expanded.len() != XWING_EXPANDED_PRIVATE_KEY_BYTES {
            return Err(E);
        }
        let dk_bytes = &expanded[..MLKEM_DK];
        let x_bytes = &expanded[MLKEM_DK..];
        let ek_bytes = &dk_bytes[DK_EK_OFFSET..DK_HASH_OFFSET];
        let h = digest::digest(&digest::SHA3_256, ek_bytes);
        if h.as_ref() != &dk_bytes[DK_HASH_OFFSET..DK_HASH_OFFSET + 32] {
            return Err(E);
        }
        let dk = DecapsulationKey::new(&ML_KEM_768, dk_bytes).map_err(|_| E)?;
        EncapsulationKey::new(&ML_KEM_768, ek_bytes).map_err(|_| E)?;
        let x = PrivateKey::from_private_key(&X25519, x_bytes).map_err(|_| E)?;
        let x_pub = x.compute_public_key().map_err(|_| E)?;
        let mut public = Vec::with_capacity(XWING_PUBLIC_KEY_BYTES);
        public.extend_from_slice(ek_bytes);
        public.extend_from_slice(x_pub.as_ref());
        Ok(Self { dk, x, public })
    }

    /// The 1216-byte public key.
    pub fn public_key(&self) -> &[u8] {
        &self.public
    }

    /// `Decapsulate(ct, sk)` of the draft. A tampered ML-KEM half yields a
    /// different secret (implicit rejection); a wrong-length ciphertext or
    /// a low-order X25519 share is an error.
    pub fn decapsulate(&self, ciphertext: &[u8]) -> Result<Key32, CryptoError> {
        if ciphertext.len() != XWING_CIPHERTEXT_BYTES {
            return Err(CryptoError::Format("X-Wing ciphertext"));
        }
        let ct_m = &ciphertext[..MLKEM_CT];
        let ct_x = &ciphertext[MLKEM_CT..];
        let ss_m = self
            .dk
            .decapsulate(Ciphertext::from(ct_m))
            .map_err(|_| CryptoError::Format("X-Wing ciphertext"))?;
        let ss_x = x25519(&self.x, ct_x)?;
        Ok(combiner(
            ss_m.as_ref(),
            ss_x.as_ref(),
            ct_x,
            &self.public[MLKEM_EK..],
        ))
    }
}

fn x25519(private: &PrivateKey, peer: &[u8]) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    const E: CryptoError = CryptoError::Format("X25519 share");
    agreement::agree(private, UnparsedPublicKey::new(&X25519, peer), E, |s| {
        if s.len() != 32 {
            return Err(E);
        }
        let mut out = Zeroizing::new([0u8; 32]);
        out.copy_from_slice(s);
        Ok(out)
    })
}

/// `Combiner(ss_M, ss_X, ct_X, pk_X)` of the draft (section 5.3).
fn combiner(ss_m: &[u8], ss_x: &[u8], ct_x: &[u8], pk_x: &[u8]) -> Key32 {
    let mut hash = digest::Context::new(&digest::SHA3_256);
    hash.update(ss_m);
    hash.update(ss_x);
    hash.update(ct_x);
    hash.update(pk_x);
    hash.update(&XWING_LABEL);
    let d = hash.finish();
    let mut out = Zeroizing::new([0u8; 32]);
    out.copy_from_slice(d.as_ref());
    Key32::from_bytes(*out)
}

/// The public key of an expanded private key.
pub fn xwing_public_key_from_private(expanded: &[u8]) -> Result<Vec<u8>, CryptoError> {
    Ok(XWingPrivateKey::from_expanded(expanded)?.public)
}

/// `Encapsulate(pk)` of the draft: the 32-byte shared secret and the
/// 1120-byte ciphertext.
pub fn xwing_encapsulate(public_key: &[u8]) -> Result<(Key32, Vec<u8>), CryptoError> {
    const E: CryptoError = CryptoError::Format("X-Wing public key");
    if public_key.len() != XWING_PUBLIC_KEY_BYTES {
        return Err(E);
    }
    let pk_m = &public_key[..MLKEM_EK];
    let pk_x = &public_key[MLKEM_EK..];
    let ek = EncapsulationKey::new(&ML_KEM_768, pk_m).map_err(|_| E)?;
    let eph = PrivateKey::generate(&X25519).map_err(|_| CryptoError::Internal)?;
    let ct_x = eph
        .compute_public_key()
        .map_err(|_| CryptoError::Internal)?;
    let ss_x = x25519(&eph, pk_x).map_err(|_| E)?;
    let (ct_m, ss_m) = ek.encapsulate().map_err(|_| CryptoError::Internal)?;
    let secret = combiner(ss_m.as_ref(), ss_x.as_ref(), ct_x.as_ref(), pk_x);
    let mut ct = Vec::with_capacity(XWING_CIPHERTEXT_BYTES);
    ct.extend_from_slice(ct_m.as_ref());
    ct.extend_from_slice(ct_x.as_ref());
    if ct.len() != XWING_CIPHERTEXT_BYTES {
        return Err(CryptoError::Internal);
    }
    Ok((secret, ct))
}

/// `Decapsulate(ct, sk)` with an expanded private key.
pub fn xwing_decapsulate(
    expanded_private_key: &[u8],
    ciphertext: &[u8],
) -> Result<Key32, CryptoError> {
    XWingPrivateKey::from_expanded(expanded_private_key)?.decapsulate(ciphertext)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_sizes() {
        let kp = XWingKeyPair::generate().unwrap();
        assert_eq!(kp.public_key.len(), XWING_PUBLIC_KEY_BYTES);
        assert_eq!(kp.private_key.len(), XWING_EXPANDED_PRIVATE_KEY_BYTES);
        let (ss, ct) = xwing_encapsulate(&kp.public_key).unwrap();
        assert_eq!(ct.len(), XWING_CIPHERTEXT_BYTES);
        let ss2 = xwing_decapsulate(kp.private_key.expose(), &ct).unwrap();
        assert_eq!(ss.expose(), ss2.expose());
        assert_eq!(
            xwing_public_key_from_private(kp.private_key.expose()).unwrap(),
            kp.public_key
        );
    }

    #[test]
    fn wrong_key_and_tampering_change_or_fail() {
        let a = XWingKeyPair::generate().unwrap();
        let b = XWingKeyPair::generate().unwrap();
        let (ss, ct) = xwing_encapsulate(&a.public_key).unwrap();
        let other = xwing_decapsulate(b.private_key.expose(), &ct).unwrap();
        assert_ne!(ss.expose(), other.expose());
        let mut bad = ct.clone();
        bad[10] ^= 1;
        let tampered = xwing_decapsulate(a.private_key.expose(), &bad).unwrap();
        assert_ne!(ss.expose(), tampered.expose());
        let mut bad_x = ct.clone();
        bad_x[MLKEM_CT + 3] ^= 0x40;
        assert!(
            xwing_decapsulate(a.private_key.expose(), &bad_x)
                .map_or(true, |s| s.expose() != ss.expose())
        );
        assert!(xwing_decapsulate(a.private_key.expose(), &ct[1..]).is_err());
    }

    #[test]
    fn corrupt_private_key_is_refused() {
        let kp = XWingKeyPair::generate().unwrap();
        let mut sk = kp.private_key.expose().to_vec();
        sk[DK_EK_OFFSET + 5] ^= 1;
        assert!(XWingPrivateKey::from_expanded(&sk).is_err());
        assert!(XWingPrivateKey::from_expanded(&sk[1..]).is_err());
    }
}
