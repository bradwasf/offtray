//! Where provider credentials live. Never the database.
//!
//! - [`MemorySecretStore`]: tests and demo mode.
//! - [`FileSecretStore`]: headless servers without an OS keychain; values
//!   sealed with AES-256-GCM under an owner-supplied wrapping key file.
//! - `KeychainSecretStore` (macOS only): generic passwords in the login
//!   keychain under one service, never synchronizable.
//!
//! In desktop host mode the server reaches the app's Keychain over the IPC
//! pipe instead; that adapter lives in the server and implements
//! [`SecretStore`] too.

mod file;
#[cfg(target_os = "macos")]
mod keychain;
mod memory;

use std::fmt;

use async_trait::async_trait;
use offtray_contracts::provider::SecretKey;

pub use file::FileSecretStore;
pub(crate) use file::decode_key;
#[cfg(target_os = "macos")]
pub use keychain::{KeychainSecretStore, NoInteractionGuard};
pub use memory::MemorySecretStore;

use crate::secret::SecretString;

/// Longest value, in UTF-16 code units (the IPC and contract limit).
pub const MAX_SECRET_VALUE_UTF16: usize = 65_536;

#[derive(Debug, thiserror::Error)]
pub enum SecretStoreError {
    #[error("secret value is too large")]
    ValueTooLarge,
    #[error("key file {0}")]
    KeyFile(&'static str),
    #[error("{0} is accessible by group or others (require mode 0600)")]
    InsecurePermissions(&'static str),
    #[error("{0} is not owned by the current user")]
    WrongOwner(&'static str),
    #[error("the key file must not be stored beside the secret store")]
    KeyBesideStore,
    #[error("secret store file {0}")]
    Corrupt(&'static str),
    #[error("secret could not be decrypted (wrong key or tampered file)")]
    Decrypt,
    #[error("secret store {operation} failed")]
    Io {
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error("Keychain {operation} failed (status {status})")]
    Keychain {
        operation: &'static str,
        status: i32,
    },
    #[error("secret store task failed")]
    Join,
    #[error(transparent)]
    Random(#[from] crate::tokens::RandomError),
}

impl SecretStoreError {
    pub(crate) fn io(operation: &'static str) -> impl FnOnce(std::io::Error) -> Self {
        move |source| Self::Io { operation, source }
    }

    /// The Keychain refused because it would have shown an access prompt
    /// (errSecInteractionNotAllowed, errSecAuthFailed, errSecUserCanceled).
    pub fn would_prompt(&self) -> bool {
        matches!(
            self,
            Self::Keychain {
                status: -25308 | -25293 | -128,
                ..
            }
        )
    }
}

/// Async key-value store for secrets, addressed by contract [`SecretKey`].
/// Deleting a missing key succeeds.
#[async_trait]
pub trait SecretStore: Send + Sync + fmt::Debug {
    async fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretStoreError>;
    async fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretStoreError>;
    async fn delete(&self, key: &SecretKey) -> Result<(), SecretStoreError>;
}

pub(crate) fn check_value(value: &str) -> Result<(), SecretStoreError> {
    // UTF-16 length <= UTF-8 length, so short strings skip the count.
    if value.len() > MAX_SECRET_VALUE_UTF16 && value.encode_utf16().count() > MAX_SECRET_VALUE_UTF16
    {
        return Err(SecretStoreError::ValueTooLarge);
    }
    Ok(())
}
