//! File-backed secret store (headless servers without an OS keychain).
//!
//! - The 256-bit wrapping key comes from an owner-supplied key file: exactly
//!   32 raw bytes, or 64 hex characters, or 43 base64url / 44 padded base64
//!   characters (surrounding whitespace ignored). It must be a regular file
//!   owned by the current user with no group/other permission bits, and it
//!   must not live in the store's directory (or below it). Otherwise
//!   [`FileSecretStore::open`] refuses.
//! - File format: `{"v":1,"entries":{"<key name>":"<base64url AEAD frame>"}}`.
//!   Key names are visible; each value is sealed separately with
//!   [`crate::crypto::aead_seal`] (AES-256-GCM, random 96-bit nonce) under
//!   the wrapping key with AAD `"offtray-secret-store-v1" || 0x00 || key
//!   name`, so sealed values cannot be swapped between names.
//! - Writes are atomic (temporary file `O_EXCL` 0600 in the same directory,
//!   fsync, rename, fsync of the directory) and serialized per instance. An
//!   existing store file that is not a private regular file is refused.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use offtray_contracts::provider::SecretKey;
use zeroize::Zeroizing;

use super::{SecretStore, SecretStoreError, check_value};
use crate::crypto::{aead_open, aead_seal};
use crate::fsutil::{self, FileCheck};
use crate::secret::{Key32, SecretString};

const AAD_PREFIX: &[u8] = b"offtray-secret-store-v1\0";
const MAX_STORE_FILE_BYTES: u64 = 64 * 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct StoreFile {
    v: u32,
    entries: BTreeMap<String, String>,
}

pub struct FileSecretStore {
    path: PathBuf,
    key: Arc<Key32>,
    lock: tokio::sync::Mutex<()>,
}

impl fmt::Debug for FileSecretStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSecretStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl FileSecretStore {
    /// Opens (or creates, mode 0600, in a 0700 directory) the store at
    /// `path`, with the wrapping key read from `key_file`.
    pub async fn open(
        path: impl AsRef<Path>,
        key_file: impl AsRef<Path>,
    ) -> Result<Self, SecretStoreError> {
        let path = path.as_ref().to_path_buf();
        let key_file = key_file.as_ref().to_path_buf();
        tokio::task::spawn_blocking(move || open_blocking(&path, &key_file))
            .await
            .map_err(|_| SecretStoreError::Join)?
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    async fn run<T, F>(&self, f: F) -> Result<T, SecretStoreError>
    where
        T: Send + 'static,
        F: FnOnce(&Path, &Key32) -> Result<T, SecretStoreError> + Send + 'static,
    {
        let _guard = self.lock.lock().await;
        let path = self.path.clone();
        let key = Arc::clone(&self.key);
        tokio::task::spawn_blocking(move || f(&path, &key))
            .await
            .map_err(|_| SecretStoreError::Join)?
    }
}

#[async_trait]
impl SecretStore for FileSecretStore {
    async fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretStoreError> {
        let name = key.as_str().to_owned();
        self.run(move |path, wrap| {
            let data = read_store(path)?;
            data.entries
                .get(&name)
                .map(|frame| unseal(wrap, &name, frame))
                .transpose()
        })
        .await
    }

    async fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretStoreError> {
        check_value(value.expose())?;
        let name = key.as_str().to_owned();
        let value = value.clone();
        self.run(move |path, wrap| {
            let mut data = read_store(path)?;
            let frame = aead_seal(wrap.expose(), value.expose().as_bytes(), &aad(&name))
                .map_err(|_| SecretStoreError::Random(crate::tokens::RandomError))?;
            data.entries.insert(name, URL_SAFE_NO_PAD.encode(frame));
            write_store(path, &data)
        })
        .await
    }

    async fn delete(&self, key: &SecretKey) -> Result<(), SecretStoreError> {
        let name = key.as_str().to_owned();
        self.run(move |path, _| {
            let mut data = read_store(path)?;
            if data.entries.remove(&name).is_some() {
                write_store(path, &data)?;
            }
            Ok(())
        })
        .await
    }
}

fn open_blocking(path: &Path, key_file: &Path) -> Result<FileSecretStore, SecretStoreError> {
    let key = read_wrapping_key(key_file)?;
    let store_dir = fsutil::parent(path);
    fsutil::create_private_dir_all(&store_dir).map_err(SecretStoreError::io("create directory"))?;
    let store_dir = store_dir
        .canonicalize()
        .map_err(SecretStoreError::io("resolve directory"))?;
    let key_dir = fsutil::parent(key_file)
        .canonicalize()
        .map_err(SecretStoreError::io("resolve key directory"))?;
    if key_dir.starts_with(&store_dir) {
        return Err(SecretStoreError::KeyBesideStore);
    }
    let path = store_dir.join(
        path.file_name()
            .ok_or(SecretStoreError::Corrupt("path has no file name"))?,
    );
    match fsutil::check_private_file(&path) {
        Ok(_) => {
            // Fail early on a wrong key or a corrupt file.
            let data = read_store(&path)?;
            if let Some((name, frame)) = data.entries.iter().next() {
                unseal(&key, name, frame)?;
            }
        }
        Err(FileCheck::NotFound) => write_store(
            &path,
            &StoreFile {
                v: 1,
                entries: BTreeMap::new(),
            },
        )?,
        Err(FileCheck::NotRegular) => {
            return Err(SecretStoreError::Corrupt("is not a regular file"));
        }
        Err(FileCheck::Insecure) => {
            return Err(SecretStoreError::InsecurePermissions("secret store file"));
        }
        Err(FileCheck::WrongOwner) => {
            return Err(SecretStoreError::WrongOwner("secret store file"));
        }
        Err(FileCheck::Io(e)) => return Err(SecretStoreError::io("inspect store file")(e)),
    }
    Ok(FileSecretStore {
        path,
        key: Arc::new(key),
        lock: tokio::sync::Mutex::new(()),
    })
}

fn aad(name: &str) -> Vec<u8> {
    let mut v = AAD_PREFIX.to_vec();
    v.extend_from_slice(name.as_bytes());
    v
}

fn unseal(key: &Key32, name: &str, frame: &str) -> Result<SecretString, SecretStoreError> {
    let bytes = URL_SAFE_NO_PAD
        .decode(frame)
        .map_err(|_| SecretStoreError::Decrypt)?;
    let plain =
        aead_open(key.expose(), &bytes, &aad(name)).map_err(|_| SecretStoreError::Decrypt)?;
    let text = String::from_utf8(plain.expose().to_vec()).map_err(|e| {
        let mut b = e.into_bytes();
        zeroize::Zeroize::zeroize(&mut b);
        SecretStoreError::Decrypt
    })?;
    Ok(SecretString::new(text))
}

fn read_store(path: &Path) -> Result<StoreFile, SecretStoreError> {
    let bytes =
        fsutil::read_limited(path, MAX_STORE_FILE_BYTES).map_err(SecretStoreError::io("read"))?;
    let data: StoreFile =
        serde_json::from_slice(&bytes).map_err(|_| SecretStoreError::Corrupt("is corrupt"))?;
    if data.v != 1 {
        return Err(SecretStoreError::Corrupt("has an unknown format version"));
    }
    if data
        .entries
        .keys()
        .any(|k| SecretKey::new(k.as_str()).is_err())
    {
        return Err(SecretStoreError::Corrupt("is corrupt"));
    }
    Ok(data)
}

fn write_store(path: &Path, data: &StoreFile) -> Result<(), SecretStoreError> {
    let bytes =
        serde_json::to_vec(data).map_err(|_| SecretStoreError::Corrupt("could not be encoded"))?;
    fsutil::write_atomic(path, &bytes).map_err(SecretStoreError::io("write"))
}

/// Reads and decodes an owner-supplied 256-bit key file (see module docs).
pub(crate) fn read_wrapping_key(key_file: &Path) -> Result<Key32, SecretStoreError> {
    match fsutil::check_private_file(key_file) {
        Ok(_) => {}
        Err(FileCheck::NotFound) => return Err(SecretStoreError::KeyFile("not found")),
        Err(FileCheck::NotRegular) => {
            return Err(SecretStoreError::KeyFile("is not a regular file"));
        }
        Err(FileCheck::Insecure) => return Err(SecretStoreError::InsecurePermissions("key file")),
        Err(FileCheck::WrongOwner) => return Err(SecretStoreError::WrongOwner("key file")),
        Err(FileCheck::Io(e)) => return Err(SecretStoreError::io("inspect key file")(e)),
    }
    let raw = Zeroizing::new(
        fsutil::read_limited(key_file, 1024).map_err(SecretStoreError::io("read key file"))?,
    );
    decode_key(&raw).ok_or(SecretStoreError::KeyFile(
        "must contain exactly 32 bytes (raw, hex or base64)",
    ))
}

pub(crate) fn decode_key(raw: &[u8]) -> Option<Key32> {
    if raw.len() == 32 {
        return Key32::from_slice(raw);
    }
    let text = std::str::from_utf8(raw).ok()?.trim();
    let decoded = Zeroizing::new(
        if text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit()) {
            (0..64)
                .step_by(2)
                .map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok())
                .collect::<Option<Vec<u8>>>()?
        } else if text.len() == 43 {
            URL_SAFE_NO_PAD
                .decode(text)
                .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(text))
                .ok()?
        } else if text.len() == 44 && text.ends_with('=') {
            STANDARD
                .decode(text)
                .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(text))
                .ok()?
        } else {
            return None;
        },
    );
    Key32::from_slice(&decoded)
}
