//! The server's root key material: the database key, the blob key and the
//! server secret, three independent random 256-bit values, kept in the
//! macOS Keychain or in protected key files apart from the data directory.
//!
//! | Value          | Keychain account | Key file            | Used for                                   |
//! | -------------- | ---------------- | ------------------- | ------------------------------------------ |
//! | database key   | `database-key`   | `database.key`      | `SQLCipher`                                |
//! | blob key       | `blob-key`       | `blob.key`          | the AES-256-GCM blob store                 |
//! | server secret  | `server-secret`  | `server-secret.key` | purpose keys via [`KeyMaterial::derive`]   |
//!
//! Values are stored as 32 raw bytes (the desktop app's Keychain format).
//! The database and blob keys exist together or not at all: if exactly one
//! is missing, loading refuses instead of silently creating a key that could
//! not decrypt existing data. A missing server secret is created (it only
//! protects session-adjacent material).

use std::fmt;
use std::path::{Path, PathBuf};

use zeroize::Zeroizing;

use crate::crypto::{CryptoError, hkdf_sha512};
use crate::fsutil::{self, FileCheck};
use crate::secret::Key32;
use crate::secret_store::SecretStoreError;
use crate::tokens::{RandomError, constant_time_eq};

pub const DATABASE_KEY_ACCOUNT: &str = "database-key";
pub const BLOB_KEY_ACCOUNT: &str = "blob-key";
pub const SERVER_SECRET_ACCOUNT: &str = "server-secret";
pub const DATABASE_KEY_FILE: &str = "database.key";
pub const BLOB_KEY_FILE: &str = "blob.key";
pub const SERVER_SECRET_FILE: &str = "server-secret.key";

const DERIVE_SALT: &[u8] = b"offtray-server-secret-v1";

/// Whether [`KeyMaterial`] was loaded or created by this call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyMaterialOrigin {
    Loaded,
    /// At least one value was created now.
    Created,
}

#[derive(Debug, thiserror::Error)]
pub enum KeyMaterialError {
    #[error(transparent)]
    Random(#[from] RandomError),
    #[error("only one of the database and blob keys exists; refusing to create the other")]
    Incomplete,
    #[error("the key directory must be outside the data directory (and not contain it)")]
    KeysBesideData,
    #[error("the key values are not independent")]
    NotIndependent,
    #[error("{name}: {reason}")]
    File {
        name: &'static str,
        reason: &'static str,
    },
    #[error("key directory {operation} failed")]
    Io {
        operation: &'static str,
        #[source]
        source: std::io::Error,
    },
    #[error(transparent)]
    Keychain(#[from] SecretStoreError),
}

/// The three root keys. `Debug` is redacted; values are wiped on drop.
#[derive(Clone)]
pub struct KeyMaterial {
    pub database_key: Key32,
    pub blob_key: Key32,
    pub server_secret: Key32,
}

impl fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("KeyMaterial(<redacted>)")
    }
}

impl KeyMaterial {
    /// Three fresh independent values.
    pub fn generate() -> Result<Self, RandomError> {
        Ok(Self {
            database_key: Key32::generate()?,
            blob_key: Key32::generate()?,
            server_secret: Key32::generate()?,
        })
    }

    /// From values received elsewhere (e.g. the desktop `init` message).
    /// Refuses if any two are equal.
    pub fn from_parts(
        database_key: Key32,
        blob_key: Key32,
        server_secret: Key32,
    ) -> Result<Self, KeyMaterialError> {
        let m = Self {
            database_key,
            blob_key,
            server_secret,
        };
        let (a, b, c) = (
            m.database_key.expose(),
            m.blob_key.expose(),
            m.server_secret.expose(),
        );
        if constant_time_eq(a, b) || constant_time_eq(a, c) || constant_time_eq(b, c) {
            return Err(KeyMaterialError::NotIndependent);
        }
        Ok(m)
    }

    /// A purpose-specific key derived from the server secret:
    /// `HKDF-SHA-512(salt = "offtray-server-secret-v1", IKM = server secret,
    /// info = purpose, L = 32)`.
    pub fn derive(&self, purpose: &str) -> Result<Key32, CryptoError> {
        let mut out = Zeroizing::new([0u8; 32]);
        hkdf_sha512(
            DERIVE_SALT,
            self.server_secret.expose(),
            &[purpose.as_bytes()],
            out.as_mut(),
        )?;
        Ok(Key32::from_bytes(*out))
    }

    /// Loads the three values from `key_dir`, creating what is missing
    /// (directory 0700, files 0600 created exclusively). `key_dir` must not
    /// be, contain or lie within `data_dir`. Blocking.
    pub fn load_or_create_in_dir(
        key_dir: &Path,
        data_dir: &Path,
    ) -> Result<(Self, KeyMaterialOrigin), KeyMaterialError> {
        let io = |operation| move |source| KeyMaterialError::Io { operation, source };
        let apart = |k: &Path, d: &Path| !(k.starts_with(d) || d.starts_with(k));
        let data_dir = resolve(data_dir).map_err(io("resolve data directory"))?;
        // Check before creating anything, then again on the resolved paths.
        if !apart(&resolve(key_dir).map_err(io("resolve"))?, &data_dir) {
            return Err(KeyMaterialError::KeysBesideData);
        }
        fsutil::create_private_dir_all(key_dir).map_err(io("create"))?;
        let key_dir = key_dir.canonicalize().map_err(io("resolve"))?;
        if !apart(&key_dir, &data_dir) {
            return Err(KeyMaterialError::KeysBesideData);
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&key_dir)
                .map_err(io("inspect"))?
                .permissions()
                .mode();
            if mode & 0o077 != 0 {
                return Err(KeyMaterialError::File {
                    name: "key directory",
                    reason: "is accessible by group or others (require mode 0700)",
                });
            }
        }
        let read = |name: &'static str| read_key_file(&key_dir.join(name), name);
        let write = |name: &'static str, key: &Key32| {
            fsutil::create_new_private(&key_dir.join(name), key.expose()).map_err(io("write"))
        };
        load_or_create(
            [
                read(DATABASE_KEY_FILE)?,
                read(BLOB_KEY_FILE)?,
                read(SERVER_SECRET_FILE)?,
            ],
            |i, key| {
                write(
                    [DATABASE_KEY_FILE, BLOB_KEY_FILE, SERVER_SECRET_FILE][i],
                    key,
                )
            },
        )
    }

    /// Loads the three values from the login keychain items of `service`,
    /// creating what is missing. Blocking (may wait on the Keychain).
    #[cfg(target_os = "macos")]
    pub fn load_or_create_in_keychain(
        service: &str,
    ) -> Result<(Self, KeyMaterialOrigin), KeyMaterialError> {
        use crate::secret_store::KeychainSecretStore as K;
        let accounts = [
            DATABASE_KEY_ACCOUNT,
            BLOB_KEY_ACCOUNT,
            SERVER_SECRET_ACCOUNT,
        ];
        let mut found: [Option<Key32>; 3] = [None, None, None];
        for (slot, account) in found.iter_mut().zip(accounts) {
            if let Some(bytes) = K::get_bytes(service, account)? {
                *slot = Some(Key32::from_slice(&bytes).ok_or(KeyMaterialError::File {
                    name: "Keychain item",
                    reason: "is not 32 bytes",
                })?);
            }
        }
        load_or_create(found, |i, key| {
            K::set_bytes(service, accounts[i], key.expose()).map_err(KeyMaterialError::from)
        })
    }
}

fn load_or_create(
    found: [Option<Key32>; 3],
    mut create: impl FnMut(usize, &Key32) -> Result<(), KeyMaterialError>,
) -> Result<(KeyMaterial, KeyMaterialOrigin), KeyMaterialError> {
    let [db, blob, server] = found;
    let mut origin = KeyMaterialOrigin::Loaded;
    let (db, blob) = match (db, blob) {
        (Some(d), Some(b)) => (d, b),
        (None, None) => {
            let (d, b) = (Key32::generate()?, Key32::generate()?);
            create(0, &d)?;
            create(1, &b)?;
            origin = KeyMaterialOrigin::Created;
            (d, b)
        }
        _ => return Err(KeyMaterialError::Incomplete),
    };
    let server = if let Some(s) = server {
        s
    } else {
        let s = Key32::generate()?;
        create(2, &s)?;
        origin = KeyMaterialOrigin::Created;
        s
    };
    Ok((KeyMaterial::from_parts(db, blob, server)?, origin))
}

fn read_key_file(path: &Path, name: &'static str) -> Result<Option<Key32>, KeyMaterialError> {
    let file_err = |reason| KeyMaterialError::File { name, reason };
    match fsutil::check_private_file(path) {
        Ok(_) => {}
        Err(FileCheck::NotFound) => return Ok(None),
        Err(FileCheck::NotRegular) => return Err(file_err("is not a regular file")),
        Err(FileCheck::Insecure) => {
            return Err(file_err(
                "is accessible by group or others (require mode 0600)",
            ));
        }
        Err(FileCheck::WrongOwner) => return Err(file_err("is not owned by the current user")),
        Err(FileCheck::Io(source)) => {
            return Err(KeyMaterialError::Io {
                operation: "inspect",
                source,
            });
        }
    }
    let raw = Zeroizing::new(fsutil::read_limited(path, 1024).map_err(|source| {
        KeyMaterialError::Io {
            operation: "read",
            source,
        }
    })?);
    crate::secret_store::decode_key(&raw)
        .map(Some)
        .ok_or_else(|| file_err("must contain exactly 32 bytes (raw, hex or base64)"))
}

fn resolve(dir: &Path) -> std::io::Result<PathBuf> {
    match dir.canonicalize() {
        Ok(p) => Ok(p),
        Err(_) => std::path::absolute(dir),
    }
}
