//! macOS Keychain secret store (`security-framework`).
//!
//! Generic-password items in the user's login keychain under one service,
//! account = secret key name, created with `kSecAttrSynchronizable = false`.
//! Login-keychain items never leave the Mac (iCloud Keychain only syncs
//! data-protection-keychain items marked synchronizable). The
//! `...ThisDeviceOnly` accessibility classes exist only in the data
//! protection keychain, which an unsigned command-line server cannot use (it
//! needs a keychain-access-groups entitlement); see the README. All calls
//! run on Tokio's blocking pool because the Keychain may block.

use std::fmt;

use async_trait::async_trait;
use offtray_contracts::provider::SecretKey;
use security_framework::item::{ItemClass, ItemSearchOptions, Limit, SearchResult};
use security_framework::passwords::{
    PasswordOptions, delete_generic_password_options, generic_password,
    set_generic_password_options,
};
use zeroize::Zeroizing;

use super::{SecretStore, SecretStoreError, check_value};
use crate::secret::SecretString;

const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

/// Generic passwords of one service in the login keychain.
#[derive(Debug, Clone)]
pub struct KeychainSecretStore {
    service: String,
}

impl KeychainSecretStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    fn options(service: &str, account: &str) -> PasswordOptions {
        let mut o = PasswordOptions::new_generic_password(service, account);
        o.set_access_synchronized(Some(false));
        o
    }

    /// Blocking: read one item's raw bytes.
    pub(crate) fn get_bytes(
        service: &str,
        account: &str,
    ) -> Result<Option<Zeroizing<Vec<u8>>>, SecretStoreError> {
        match generic_password(Self::options(service, account)) {
            Ok(v) => Ok(Some(Zeroizing::new(v))),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(SecretStoreError::Keychain {
                operation: "read",
                status: e.code(),
            }),
        }
    }

    /// Blocking: create or replace one item.
    pub(crate) fn set_bytes(
        service: &str,
        account: &str,
        value: &[u8],
    ) -> Result<(), SecretStoreError> {
        let mut o = Self::options(service, account);
        o.set_label(service);
        set_generic_password_options(value, o).map_err(|e| SecretStoreError::Keychain {
            operation: "write",
            status: e.code(),
        })
    }

    /// Blocking: delete one item (missing is fine).
    pub(crate) fn delete_item(service: &str, account: &str) -> Result<(), SecretStoreError> {
        match delete_generic_password_options(Self::options(service, account)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(SecretStoreError::Keychain {
                operation: "delete",
                status: e.code(),
            }),
        }
    }

    /// Deletes every item of this service (only this service); returns how
    /// many. Used by tests to clean up what they created.
    pub async fn delete_all(&self) -> Result<usize, SecretStoreError> {
        let service = self.service.clone();
        tokio::task::spawn_blocking(move || {
            let found = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .service(&service)
                .load_attributes(true)
                .limit(Limit::All)
                .search();
            let results = match found {
                Ok(r) => r,
                Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => return Ok(0),
                Err(e) => {
                    return Err(SecretStoreError::Keychain {
                        operation: "search",
                        status: e.code(),
                    });
                }
            };
            let accounts: Vec<String> = results
                .into_iter()
                .filter_map(|r| match r {
                    SearchResult::Dict(_) => r.simplify_dict().and_then(|d| d.get("acct").cloned()),
                    _ => None,
                })
                .collect();
            for a in &accounts {
                Self::delete_item(&service, a)?;
            }
            Ok(accounts.len())
        })
        .await
        .map_err(|_| SecretStoreError::Join)?
    }
}

#[async_trait]
impl SecretStore for KeychainSecretStore {
    async fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretStoreError> {
        let service = self.service.clone();
        let account = key.as_str().to_owned();
        let bytes = tokio::task::spawn_blocking(move || Self::get_bytes(&service, &account))
            .await
            .map_err(|_| SecretStoreError::Join)??;
        bytes
            .map(|b| {
                std::str::from_utf8(&b)
                    .map(|s| SecretString::new(s.to_owned()))
                    .map_err(|_| SecretStoreError::Corrupt("item is not UTF-8"))
            })
            .transpose()
    }

    async fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretStoreError> {
        check_value(value.expose())?;
        let service = self.service.clone();
        let account = key.as_str().to_owned();
        let value = value.clone();
        tokio::task::spawn_blocking(move || {
            Self::set_bytes(&service, &account, value.expose().as_bytes())
        })
        .await
        .map_err(|_| SecretStoreError::Join)?
    }

    async fn delete(&self, key: &SecretKey) -> Result<(), SecretStoreError> {
        let service = self.service.clone();
        let account = key.as_str().to_owned();
        tokio::task::spawn_blocking(move || Self::delete_item(&service, &account))
            .await
            .map_err(|_| SecretStoreError::Join)?
    }
}

/// While alive, Keychain calls in this process fail with
/// errSecInteractionNotAllowed instead of showing an access prompt (tests).
pub struct NoInteractionGuard {
    _lock: security_framework::os::macos::keychain::KeychainUserInteractionLock,
}

impl fmt::Debug for NoInteractionGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("NoInteractionGuard")
    }
}

impl NoInteractionGuard {
    pub fn new() -> Result<Self, SecretStoreError> {
        security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()
            .map(|lock| Self { _lock: lock })
            .map_err(|e| SecretStoreError::Keychain {
                operation: "disable interaction",
                status: e.code(),
            })
    }
}
