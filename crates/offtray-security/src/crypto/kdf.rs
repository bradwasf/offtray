//! Argon2id passphrase-derived keys (RFC 9106, `RustCrypto` `argon2`).
//!
//! Defaults follow RFC 9106 section 4, second recommended option: 64 MiB,
//! 3 passes, 4 lanes, 128-bit salt, 256-bit output (Argon2id, version 0x13).
//! Parameters below OWASP's minimum (19 MiB, 2 passes) are refused, and so
//! are absurd ones (over 1 GiB, 64 passes or 16 lanes) that a tampered
//! parameter record could use to exhaust the server. Store the parameters
//! next to the salt so they can be raised later. Passphrases are
//! NFC-normalised so the same visible passphrase typed on different
//! keyboards derives the same key.

use argon2::{Algorithm, Argon2, Params, Version};
use unicode_normalization::UnicodeNormalization;
use zeroize::Zeroizing;

use crate::secret::SecretBytes;
use crate::tokens::{RandomError, fill_random};

pub const ARGON2_SALT_BYTES: usize = 16;
pub const ARGON2_ALGORITHM: Algorithm = Algorithm::Argon2id;
pub const ARGON2_VERSION: Version = Version::V0x13;

/// Argon2id cost parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Argon2idParams {
    /// Memory in KiB.
    pub memory_kib: u32,
    /// Passes (time cost).
    pub passes: u32,
    /// Lanes.
    pub parallelism: u32,
    /// Output bytes (32-64).
    pub output_len: usize,
}

impl Argon2idParams {
    /// RFC 9106 section 4, second recommended option.
    pub const DEFAULT: Self = Self {
        memory_kib: 64 * 1024,
        passes: 3,
        parallelism: 4,
        output_len: 32,
    };
    /// OWASP minimum.
    pub const MIN_MEMORY_KIB: u32 = 19 * 1024;
    pub const MIN_PASSES: u32 = 2;
    pub const MAX_MEMORY_KIB: u32 = 1024 * 1024;
    pub const MAX_PASSES: u32 = 64;
    pub const MAX_PARALLELISM: u32 = 16;

    fn check(&self) -> Result<Params, KdfError> {
        if self.memory_kib < Self::MIN_MEMORY_KIB
            || self.passes < Self::MIN_PASSES
            || self.parallelism < 1
            || self.output_len < 32
        {
            return Err(KdfError::WeakParameters);
        }
        if self.memory_kib > Self::MAX_MEMORY_KIB
            || self.passes > Self::MAX_PASSES
            || self.parallelism > Self::MAX_PARALLELISM
            || self.output_len > 64
        {
            return Err(KdfError::ExcessiveParameters);
        }
        Params::new(
            self.memory_kib,
            self.passes,
            self.parallelism,
            Some(self.output_len),
        )
        .map_err(|_| KdfError::WeakParameters)
    }
}

impl Default for Argon2idParams {
    fn default() -> Self {
        Self::DEFAULT
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KdfError {
    #[error("passphrase must not be empty")]
    EmptyPassphrase,
    #[error("salt must be at least 16 bytes")]
    ShortSalt,
    #[error("Argon2id parameters are below the enforced minimum")]
    WeakParameters,
    #[error("Argon2id parameters exceed the enforced maximum")]
    ExcessiveParameters,
    #[error("key derivation failed")]
    Failed,
    #[error(transparent)]
    Random(#[from] RandomError),
}

/// 16 random bytes.
pub fn generate_kdf_salt() -> Result<[u8; ARGON2_SALT_BYTES], RandomError> {
    let mut salt = [0u8; ARGON2_SALT_BYTES];
    fill_random(&mut salt)?;
    Ok(salt)
}

/// Derives `params.output_len` bytes from `passphrase` (CPU and memory
/// heavy: call from a blocking thread, or use
/// [`derive_key_from_passphrase_async`]).
pub fn derive_key_from_passphrase(
    passphrase: &str,
    salt: &[u8],
    params: &Argon2idParams,
) -> Result<SecretBytes, KdfError> {
    if passphrase.is_empty() {
        return Err(KdfError::EmptyPassphrase);
    }
    if salt.len() < ARGON2_SALT_BYTES {
        return Err(KdfError::ShortSalt);
    }
    let argon = Argon2::new(ARGON2_ALGORITHM, ARGON2_VERSION, params.check()?);
    let normalized = Zeroizing::new(passphrase.nfc().collect::<String>());
    let mut out = Zeroizing::new(vec![0u8; params.output_len]);
    argon
        .hash_password_into(normalized.as_bytes(), salt, &mut out)
        .map_err(|_| KdfError::Failed)?;
    Ok(SecretBytes::new(out.to_vec()))
}

/// [`derive_key_from_passphrase`] on Tokio's blocking pool.
pub async fn derive_key_from_passphrase_async(
    passphrase: crate::secret::SecretString,
    salt: Vec<u8>,
    params: Argon2idParams,
) -> Result<SecretBytes, KdfError> {
    tokio::task::spawn_blocking(move || {
        derive_key_from_passphrase(passphrase.expose(), &salt, &params)
    })
    .await
    .map_err(|_| KdfError::Failed)?
}
