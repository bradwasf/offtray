//! The project's cryptographic helpers. Every primitive comes from AWS-LC
//! (`aws-lc-rs`), except Argon2id (`RustCrypto` `argon2`). The constructions
//! below combine primitives following published designs; wire formats are
//! versioned and documented in the README.
//!
//! - [`aead`]: AES-256-GCM with a versioned frame;
//! - [`hkdf`]: HKDF with SHA-512;
//! - [`hybrid_kem`]: ML-KEM-768 + X25519 combined with HKDF-SHA-512, and
//!   sealed envelopes to a hybrid recipient;
//! - [`hybrid_sig`]: Ed25519 AND ML-DSA-65 signatures;
//! - [`kdf`]: Argon2id passphrase-derived keys;
//! - [`xwing`]: the X-Wing hybrid KEM (draft-connolly-cfrg-xwing-kem-10);
//! - [`recipient_stream`]: a chunked AEAD stream encrypted to an X-Wing
//!   recipient (encrypted backups);
//! - [`key_file`]: private keys sealed with a passphrase (Argon2id +
//!   AES-256-GCM);
//! - [`armor`]: the text armour of key and signature files.

pub mod aead;
pub mod armor;
pub mod hkdf;
pub mod hybrid_kem;
pub mod hybrid_sig;
pub mod kdf;
pub mod key_file;
pub mod recipient_stream;
pub mod xwing;

pub use aead::{AEAD_VERSION, aead_open, aead_seal};
pub use hkdf::hkdf_sha512;
pub use hybrid_kem::{
    HybridKemKeyPair, hybrid_decapsulate, hybrid_encapsulate, hybrid_kem_public_key_from_private,
    open_from_recipient, seal_to_recipient,
};
pub use hybrid_sig::{
    HybridSigningKeyPair, hybrid_sign, hybrid_signing_public_key_from_private, hybrid_verify,
};
pub use kdf::{Argon2idParams, derive_key_from_passphrase, generate_kdf_salt};

/// A cryptographic operation failed. Deliberately coarse: callers must not
/// learn which check failed while opening or decapsulating.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CryptoError {
    /// Authentication failed: tampered, truncated, wrong key, wrong AAD or
    /// unknown version.
    #[error("decryption failed")]
    Decrypt,
    /// A key, ciphertext or envelope does not have the documented encoding.
    #[error("invalid {0} encoding")]
    Format(&'static str),
    /// A key has the wrong length.
    #[error("key must be {0} bytes")]
    KeyLength(usize),
    #[error("the random number generator failed")]
    Random,
    /// The underlying library reported an error (should not happen).
    #[error("cryptographic operation failed")]
    Internal,
}

impl From<crate::tokens::RandomError> for CryptoError {
    fn from(_: crate::tokens::RandomError) -> Self {
        Self::Random
    }
}
