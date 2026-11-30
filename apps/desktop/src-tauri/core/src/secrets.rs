//! Keychain-backed secret storage: the database and blob keys, and the
//! secret broker that serves the server's `secret.get/set/delete`.
//!
//! Items are generic passwords in the user's login keychain, never
//! synchronizable, labelled with their service. The broker validates keys
//! against the contract pattern before touching the Keychain and can only
//! address its own service. Nothing here logs or prints a value.
//!
//! Services (namespace = bundle id, `<bundleId>.dev` for debug builds,
//! `<bundleId>.tests.<run>` for tests and the smoke test):
//! - `<namespace>.database`: accounts `database-key` and `blob-key`;
//! - `<namespace>.secrets`: one account per server `SecretKey`.

use std::collections::HashMap;
use std::sync::Mutex;

use base64::Engine as _;
use offtray_ipc::{Base64Key, RedactedString, RequestId, SecretResult, ServerToShell};
use zeroize::Zeroizing;

/// Upper bound for one stored value (a `secret.set` value is at most 65 536
/// UTF-16 units, i.e. at most 192 KiB of UTF-8).
pub const MAX_ITEM_BYTES: usize = 256 * 1024;

pub const DATABASE_KEY_ACCOUNT: &str = "database-key";
pub const BLOB_KEY_ACCOUNT: &str = "blob-key";

#[derive(Debug, thiserror::Error)]
pub enum SecretError {
    #[error("Keychain {operation} failed (status {status})")]
    Keychain {
        operation: &'static str,
        status: i32,
    },
    #[error("value too large")]
    TooLarge,
    #[error("stored key is malformed")]
    Malformed,
    #[error("random number generator failed")]
    Random,
}

impl SecretError {
    /// The operation would have needed user interaction (an access prompt).
    pub fn would_prompt(&self) -> bool {
        // errSecInteractionNotAllowed, errSecAuthFailed, errSecUserCanceled
        matches!(
            self,
            Self::Keychain {
                status: -25308 | -25293 | -128,
                ..
            }
        )
    }
}

/// A secret store addressed by account name within one service.
pub trait SecretStore: Send + Sync {
    fn get(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError>;
    fn set(&self, account: &str, value: &[u8]) -> Result<(), SecretError>;
    /// Deleting a missing item succeeds.
    fn delete(&self, account: &str) -> Result<(), SecretError>;
    /// Deletes every item of the service; returns how many were removed.
    fn delete_all(&self) -> Result<usize, SecretError>;
}

/// Keychain service names for one namespace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeychainNamespace {
    base: String,
}

impl KeychainNamespace {
    pub fn new(base: impl Into<String>) -> Self {
        Self { base: base.into() }
    }
    /// A unique namespace for one test run: `<bundleId>.tests.<run>`.
    pub fn tests(bundle_id: &str, run: &str) -> Self {
        Self::new(format!("{bundle_id}.tests.{run}"))
    }
    pub fn database_service(&self) -> String {
        format!("{}.database", self.base)
    }
    pub fn secrets_service(&self) -> String {
        format!("{}.secrets", self.base)
    }
}

/// In-memory store for tests.
#[derive(Debug, Default)]
pub struct MemoryStore {
    items: Mutex<HashMap<String, Zeroizing<Vec<u8>>>>,
}

impl MemoryStore {
    pub fn len(&self) -> usize {
        self.items.lock().map_or(0, |i| i.len())
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
        Ok(self.items.lock().ok().and_then(|i| i.get(account).cloned()))
    }
    fn set(&self, account: &str, value: &[u8]) -> Result<(), SecretError> {
        if value.len() > MAX_ITEM_BYTES {
            return Err(SecretError::TooLarge);
        }
        if let Ok(mut i) = self.items.lock() {
            i.insert(account.to_owned(), Zeroizing::new(value.to_vec()));
        }
        Ok(())
    }
    fn delete(&self, account: &str) -> Result<(), SecretError> {
        if let Ok(mut i) = self.items.lock() {
            i.remove(account);
        }
        Ok(())
    }
    fn delete_all(&self) -> Result<usize, SecretError> {
        Ok(self.items.lock().map_or(0, |mut i| {
            let n = i.len();
            i.clear();
            n
        }))
    }
}

#[cfg(target_os = "macos")]
pub use keychain::{KeychainStore, NoInteractionGuard};

#[cfg(target_os = "macos")]
mod keychain {
    use security_framework::item::{ItemClass, ItemSearchOptions, Limit, SearchResult};
    use security_framework::passwords::{
        PasswordOptions, delete_generic_password_options, generic_password,
        set_generic_password_options,
    };
    use zeroize::Zeroizing;

    use super::{MAX_ITEM_BYTES, SecretError, SecretStore};

    const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

    /// Generic-password items of one service in the login keychain.
    #[derive(Debug, Clone)]
    pub struct KeychainStore {
        service: String,
    }

    impl KeychainStore {
        pub fn new(service: impl Into<String>) -> Self {
            Self {
                service: service.into(),
            }
        }

        pub fn service(&self) -> &str {
            &self.service
        }

        fn options(&self, account: &str) -> PasswordOptions {
            let mut o = PasswordOptions::new_generic_password(&self.service, account);
            o.set_access_synchronized(Some(false));
            o
        }

        fn accounts(&self) -> Result<Vec<String>, SecretError> {
            let found = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .service(&self.service)
                .load_attributes(true)
                .limit(Limit::All)
                .search();
            let results = match found {
                Ok(r) => r,
                Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => return Ok(vec![]),
                Err(e) => {
                    return Err(SecretError::Keychain {
                        operation: "search",
                        status: e.code(),
                    });
                }
            };
            Ok(results
                .into_iter()
                .filter_map(|r| match r {
                    SearchResult::Dict(_) => r.simplify_dict().and_then(|d| d.get("acct").cloned()),
                    _ => None,
                })
                .collect())
        }
    }

    impl SecretStore for KeychainStore {
        fn get(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, SecretError> {
            match generic_password(self.options(account)) {
                Ok(v) => Ok(Some(Zeroizing::new(v))),
                Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
                Err(e) => Err(SecretError::Keychain {
                    operation: "read",
                    status: e.code(),
                }),
            }
        }

        fn set(&self, account: &str, value: &[u8]) -> Result<(), SecretError> {
            if value.len() > MAX_ITEM_BYTES {
                return Err(SecretError::TooLarge);
            }
            let mut o = self.options(account);
            o.set_label(&self.service);
            set_generic_password_options(value, o).map_err(|e| SecretError::Keychain {
                operation: "write",
                status: e.code(),
            })
        }

        fn delete(&self, account: &str) -> Result<(), SecretError> {
            match delete_generic_password_options(self.options(account)) {
                Ok(()) => Ok(()),
                Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
                Err(e) => Err(SecretError::Keychain {
                    operation: "delete",
                    status: e.code(),
                }),
            }
        }

        fn delete_all(&self) -> Result<usize, SecretError> {
            let accounts = self.accounts()?;
            for a in &accounts {
                self.delete(a)?;
            }
            Ok(accounts.len())
        }
    }

    /// While alive, Keychain operations fail instead of showing an access
    /// prompt (used by tests and the smoke test).
    pub struct NoInteractionGuard {
        _lock: security_framework::os::macos::keychain::KeychainUserInteractionLock,
    }

    impl std::fmt::Debug for NoInteractionGuard {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("NoInteractionGuard")
        }
    }

    impl NoInteractionGuard {
        pub fn new() -> Result<Self, SecretError> {
            security_framework::os::macos::keychain::SecKeychain::disable_user_interaction()
                .map(|lock| Self { _lock: lock })
                .map_err(|e| SecretError::Keychain {
                    operation: "disable interaction",
                    status: e.code(),
                })
        }
    }
}

/// 32 bytes from the operating system's CSPRNG.
pub fn random_key() -> Result<Zeroizing<[u8; 32]>, SecretError> {
    let mut key = Zeroizing::new([0u8; 32]);
    getrandom::fill(key.as_mut()).map_err(|_| SecretError::Random)?;
    Ok(key)
}

/// A fresh 256-bit bootstrap secret, base64url without padding (43 chars).
pub fn bootstrap_secret() -> Result<offtray_ipc::BootstrapSecret, SecretError> {
    let bytes = random_key()?;
    let encoded = Zeroizing::new(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(*bytes));
    offtray_ipc::BootstrapSecret::new(encoded.as_str()).map_err(|_| SecretError::Malformed)
}

/// Reads a 32-byte key, creating it on first use. Returned as standard
/// base64 for `init`.
pub fn get_or_create_key(store: &dyn SecretStore, account: &str) -> Result<Base64Key, SecretError> {
    let raw = if let Some(existing) = store.get(account)? {
        if existing.len() != 32 {
            return Err(SecretError::Malformed);
        }
        existing
    } else {
        let key = random_key()?;
        store.set(account, key.as_ref())?;
        Zeroizing::new(key.to_vec())
    };
    let encoded = Zeroizing::new(base64::engine::general_purpose::STANDARD.encode(raw.as_slice()));
    Base64Key::new(encoded.as_str()).map_err(|_| SecretError::Malformed)
}

/// The database and blob keys: two independent random values.
#[derive(Debug, Clone)]
pub struct HostKeys {
    pub database: Base64Key,
    pub blob: Base64Key,
}

pub fn host_keys(store: &dyn SecretStore) -> Result<HostKeys, SecretError> {
    Ok(HostKeys {
        database: get_or_create_key(store, DATABASE_KEY_ACCOUNT)?,
        blob: get_or_create_key(store, BLOB_KEY_ACCOUNT)?,
    })
}

/// Serves the server's `secret.*` requests from one store.
pub struct SecretBroker {
    store: Box<dyn SecretStore>,
}

impl std::fmt::Debug for SecretBroker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretBroker")
    }
}

impl SecretBroker {
    pub fn new(store: Box<dyn SecretStore>) -> Self {
        Self { store }
    }

    /// Answers a `secret.*` message; `None` for other messages. Blocking
    /// (Keychain); call off the async runtime.
    pub fn handle(&self, message: &ServerToShell) -> Option<SecretResult> {
        let failed = |id| SecretResult {
            id,
            ok: false,
            value: None,
        };
        Some(match message {
            ServerToShell::SecretGet(g) => match self.store.get(g.key.as_str()) {
                Ok(Some(bytes)) => match std::str::from_utf8(&bytes) {
                    Ok(s) => SecretResult {
                        id: g.id,
                        ok: true,
                        value: Some(RedactedString::new(s)),
                    },
                    Err(_) => failed(g.id),
                },
                Ok(None) => SecretResult {
                    id: g.id,
                    ok: true,
                    value: None,
                },
                Err(_) => failed(g.id),
            },
            ServerToShell::SecretSet(s) => SecretResult {
                id: s.id,
                ok: self
                    .store
                    .set(s.key.as_str(), s.value.as_str().as_bytes())
                    .is_ok(),
                value: None,
            },
            ServerToShell::SecretDelete(d) => SecretResult {
                id: d.id,
                ok: self.store.delete(d.key.as_str()).is_ok(),
                value: None,
            },
            _ => return None,
        })
    }

    /// The reply to a `secret.*` request whose key or value failed
    /// validation: `ok: false`, nothing touched.
    pub fn rejected(id: RequestId) -> SecretResult {
        SecretResult {
            id,
            ok: false,
            value: None,
        }
    }

    pub fn delete_all(&self) -> Result<usize, SecretError> {
        self.store.delete_all()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use offtray_ipc::{Decoded, decode_line};

    use super::*;

    fn msg(line: &str) -> ServerToShell {
        match decode_line::<ServerToShell>(line.as_bytes()) {
            Ok(Decoded::Message(m)) => m,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn keys_are_independent_random_and_stable() {
        let store = MemoryStore::default();
        let a = host_keys(&store).unwrap();
        let b = host_keys(&store).unwrap();
        assert_eq!(a.database, b.database);
        assert_eq!(a.blob, b.blob);
        assert_ne!(a.database, a.blob);
        assert_eq!(a.database.as_str().len(), 44);
        assert_eq!(store.len(), 2);
        // A corrupted stored key is reported, not silently replaced.
        store.set(DATABASE_KEY_ACCOUNT, b"short").unwrap();
        assert!(matches!(host_keys(&store), Err(SecretError::Malformed)));
        let s = bootstrap_secret().unwrap();
        assert_eq!(s.as_str().len(), 43);
        assert_ne!(s, bootstrap_secret().unwrap());
    }

    #[test]
    fn broker_round_trip() {
        let broker = SecretBroker::new(Box::new(MemoryStore::default()));
        let r = broker
            .handle(&msg(r#"{"type":"secret.get","id":1,"key":"gmail/a1"}"#))
            .unwrap();
        assert!(r.ok && r.value.is_none());
        let r = broker
            .handle(&msg(
                r#"{"type":"secret.set","id":2,"key":"gmail/a1","value":"s3cr3t"}"#,
            ))
            .unwrap();
        assert!(r.ok && r.value.is_none() && r.id.get() == 2);
        let r = broker
            .handle(&msg(r#"{"type":"secret.get","id":3,"key":"gmail/a1"}"#))
            .unwrap();
        assert_eq!(r.value.as_ref().map(RedactedString::expose), Some("s3cr3t"));
        let r = broker
            .handle(&msg(r#"{"type":"secret.delete","id":4,"key":"gmail/a1"}"#))
            .unwrap();
        assert!(r.ok);
        let r = broker
            .handle(&msg(r#"{"type":"secret.get","id":5,"key":"gmail/a1"}"#))
            .unwrap();
        assert!(r.ok && r.value.is_none());
        assert!(
            broker
                .handle(&msg(r#"{"type":"badge","count":1}"#))
                .is_none()
        );
        let rejected = SecretBroker::rejected(RequestId::new(9).unwrap());
        assert!(!rejected.ok && rejected.value.is_none());
    }

    /// Real Keychain round trip under a unique test service. Skipped (with a
    /// note) if the system would show an access prompt; never weakened.
    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_round_trip_under_test_service() {
        let guard = NoInteractionGuard::new();
        let run = uuid::Uuid::new_v4().simple().to_string();
        let ns = KeychainNamespace::tests(crate::identity::BUNDLE_ID, &format!("unit-{run}"));
        let store = KeychainStore::new(ns.secrets_service());
        match store.set("probe", b"v1") {
            Ok(()) => {}
            Err(e) if e.would_prompt() => {
                let _ = writeln_skip("keychain test skipped: the Keychain would prompt");
                return;
            }
            Err(e) => panic!("{e}"),
        }
        assert_eq!(
            store.get("probe").unwrap().as_deref().map(Vec::as_slice),
            Some(&b"v1"[..])
        );
        store.set("probe", b"v2").unwrap();
        store.set("other/key", b"x").unwrap();
        assert_eq!(
            store.get("probe").unwrap().as_deref().map(Vec::as_slice),
            Some(&b"v2"[..])
        );
        let keys = host_keys(&KeychainStore::new(ns.database_service())).unwrap();
        assert_ne!(keys.database, keys.blob);
        assert_eq!(store.delete_all().unwrap(), 2);
        assert_eq!(
            KeychainStore::new(ns.database_service())
                .delete_all()
                .unwrap(),
            2
        );
        assert!(store.get("probe").unwrap().is_none());
        store.delete("probe").unwrap();
        drop(guard);
    }

    #[cfg(target_os = "macos")]
    fn writeln_skip(note: &str) -> std::io::Result<()> {
        use std::io::Write as _;
        writeln!(std::io::stderr(), "{note}")
    }
}
