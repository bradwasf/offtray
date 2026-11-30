//! AES-256-GCM with a versioned frame.
//!
//! ```text
//! frame   = 0x01 (version) || nonce (12, random) || ciphertext || tag (16)
//! GCM AAD = "offtray-aead-v1" || 0x00 || 0x01 (version) || caller AAD
//! ```
//!
//! The version byte and the caller's context are both authenticated. Nonces
//! are 96 random bits from AWS-LC's CSPRNG (`RandomizedNonceKey`); random
//! nonces are safe for up to 2^32 messages per key (NIST SP 800-38D 8.3),
//! far more than any key here encrypts.

use aws_lc_rs::aead::{AES_256_GCM, Aad, NONCE_LEN, Nonce, RandomizedNonceKey};

use super::CryptoError;
use crate::secret::SecretBytes;

pub const AEAD_VERSION: u8 = 0x01;
pub const AEAD_KEY_BYTES: usize = 32;
pub const AEAD_NONCE_BYTES: usize = NONCE_LEN;
pub const AEAD_TAG_BYTES: usize = 16;
/// Frame overhead: version + nonce + tag.
pub const AEAD_OVERHEAD: usize = 1 + AEAD_NONCE_BYTES + AEAD_TAG_BYTES;
const AAD_PREFIX: &[u8] = b"offtray-aead-v1\0";

fn full_aad(aad: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(AAD_PREFIX.len() + 1 + aad.len());
    v.extend_from_slice(AAD_PREFIX);
    v.push(AEAD_VERSION);
    v.extend_from_slice(aad);
    v
}

fn key(bytes: &[u8]) -> Result<RandomizedNonceKey, CryptoError> {
    if bytes.len() != AEAD_KEY_BYTES {
        return Err(CryptoError::KeyLength(AEAD_KEY_BYTES));
    }
    RandomizedNonceKey::new(&AES_256_GCM, bytes).map_err(|_| CryptoError::Internal)
}

/// Seals `plaintext` under a 32-byte `key`, binding `aad`.
pub fn aead_seal(key_bytes: &[u8], plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>, CryptoError> {
    let key = key(key_bytes)?;
    let mut body = Vec::with_capacity(plaintext.len() + AEAD_TAG_BYTES);
    body.extend_from_slice(plaintext);
    let nonce = key
        .seal_in_place_append_tag(Aad::from(full_aad(aad)), &mut body)
        .map_err(|_| CryptoError::Internal)?;
    let mut frame = Vec::with_capacity(AEAD_OVERHEAD + plaintext.len());
    frame.push(AEAD_VERSION);
    frame.extend_from_slice(nonce.as_ref());
    frame.extend_from_slice(&body);
    Ok(frame)
}

/// Opens a frame made by [`aead_seal`]. Any tampering, truncation, unknown
/// version, wrong key or wrong AAD yields [`CryptoError::Decrypt`].
pub fn aead_open(key_bytes: &[u8], frame: &[u8], aad: &[u8]) -> Result<SecretBytes, CryptoError> {
    let key = key(key_bytes)?;
    if frame.len() < AEAD_OVERHEAD || frame[0] != AEAD_VERSION {
        return Err(CryptoError::Decrypt);
    }
    let nonce = Nonce::try_assume_unique_for_key(&frame[1..=AEAD_NONCE_BYTES])
        .map_err(|_| CryptoError::Decrypt)?;
    let mut buf = zeroize::Zeroizing::new(frame[1 + AEAD_NONCE_BYTES..].to_vec());
    key.open_in_place(nonce, Aad::from(full_aad(aad)), &mut buf[..])
        .map(|p| SecretBytes::new(p.to_vec()))
        .map_err(|_| CryptoError::Decrypt)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use aws_lc_rs::aead::{LessSafeKey, UnboundKey};

    use super::*;

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    /// The frame is exactly version || nonce || AES-256-GCM(ct || tag) under
    /// the documented AAD: re-open a frame with plain AES-256-GCM.
    #[test]
    fn frame_is_plain_aes_256_gcm_under_the_documented_aad() {
        let k = [7u8; 32];
        let frame = aead_seal(&k, b"synthetic", b"ctx").unwrap();
        assert_eq!(frame.len(), AEAD_OVERHEAD + 9);
        let raw = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &k).unwrap());
        let nonce = Nonce::try_assume_unique_for_key(&frame[1..13]).unwrap();
        let mut body = frame[13..].to_vec();
        let mut aad = b"offtray-aead-v1\0\x01".to_vec();
        aad.extend_from_slice(b"ctx");
        let pt = raw.open_in_place(nonce, Aad::from(aad), &mut body).unwrap();
        assert_eq!(pt, b"synthetic");
    }

    /// AES-256-GCM known answers (`McGrew` & `Viega`, "The Galois/Counter Mode
    /// of Operation", test cases 13 and 14): proves the primitive in use.
    #[test]
    fn aes_256_gcm_known_answers() {
        let raw = LessSafeKey::new(UnboundKey::new(&AES_256_GCM, &[0u8; 32]).unwrap());
        let n = || Nonce::try_assume_unique_for_key(&[0u8; 12]).unwrap();
        let mut empty: Vec<u8> = Vec::new();
        let tag = raw
            .seal_in_place_separate_tag(n(), Aad::empty(), &mut empty)
            .unwrap();
        assert_eq!(tag.as_ref(), unhex("530f8afbc74536b9a963b4f1c4cb738b"));
        let mut block = vec![0u8; 16];
        let tag = raw
            .seal_in_place_separate_tag(n(), Aad::empty(), &mut block)
            .unwrap();
        assert_eq!(block, unhex("cea7403d4d606b6e074ec5d3baf39d18"));
        assert_eq!(tag.as_ref(), unhex("d0d1c8a799996bf0265b98b5d48ab919"));
    }
}
