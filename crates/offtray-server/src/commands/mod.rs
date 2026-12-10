//! The subcommands. Each returns a process exit code; messages for the
//! operator go to stderr in plain language.

pub mod backup;
pub mod backup_key;
pub mod doctor;
pub mod healthcheck;
pub mod init;
pub mod lock;
pub mod restore;
pub mod run;
pub mod scheduled;
pub mod setup_code;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use offtray_contracts::provider::Clock;
#[cfg(target_os = "macos")]
use offtray_contracts::provider::SecretKey;
use offtray_security::keys::{BLOB_KEY_FILE, DATABASE_KEY_FILE, KeyMaterial};
use offtray_security::secret_store::{FileSecretStore, SecretStore};
use offtray_storage::{Key256, OpenOptions, Store, StoreKeys};

use crate::cli::Locate;
use crate::config::{self, CONFIG_FILE, Config, KeySource};
use crate::meta;

/// A user-facing failure: one or more plain-language sentences.
#[derive(Debug, Clone)]
pub struct Failure(pub String);

impl Failure {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<String> for Failure {
    fn from(s: String) -> Self {
        Self(s)
    }
}

impl From<&str> for Failure {
    fn from(s: &str) -> Self {
        Self(s.to_owned())
    }
}

/// The configuration file for `locate`.
pub fn config_path(locate: &Locate) -> Result<PathBuf, Failure> {
    if let Some(c) = &locate.config {
        return config::absolute(c).map_err(|_| Failure::new("The --config path is not usable."));
    }
    let dir = match &locate.data_dir {
        Some(d) => {
            config::absolute(d).map_err(|_| Failure::new("The --data-dir path is not usable."))?
        }
        None => config::default_data_dir().ok_or_else(|| {
            Failure::new("Cannot find the home directory; pass --data-dir or --config.")
        })?,
    };
    Ok(dir.join(CONFIG_FILE))
}

/// Loads the configuration of an existing installation.
pub fn load_config(locate: &Locate) -> Result<(Config, PathBuf), Failure> {
    let path = config_path(locate)?;
    if !path.exists() {
        return Err(Failure::new(format!(
            "No configuration at {}.\nCreate an installation first: {} init{}",
            path.display(),
            meta::BINARY,
            locate
                .data_dir
                .as_ref()
                .map_or_else(String::new, |d| format!(" --data-dir {}", d.display()))
        )));
    }
    let config = Config::load(&path).map_err(|e| Failure::new(e.to_string()))?;
    Ok((config, path))
}

/// Loads the three keys (blocking). Never creates the database or blob key
/// of an existing installation: missing keys are an error.
pub fn load_keys(config: &Config) -> Result<KeyMaterial, Failure> {
    match config.keys.source {
        KeySource::Files => {
            let Some(dir) = &config.keys.key_dir else {
                return Err(Failure::new(
                    "keys.key_dir is not set in the configuration.",
                ));
            };
            for name in [DATABASE_KEY_FILE, BLOB_KEY_FILE] {
                if !dir.join(name).exists() {
                    return Err(Failure::new(format!(
                        "The key file {} is missing. Without it the data cannot be read; restore it from your key backup.",
                        dir.join(name).display()
                    )));
                }
            }
            KeyMaterial::load_or_create_in_dir(dir, &config.data_dir)
                .map(|(k, _)| k)
                .map_err(|e| Failure::new(format!("The keys could not be loaded: {e}.")))
        }
        KeySource::Keychain => load_keychain_keys(&config.keychain_service()),
    }
}

#[cfg(target_os = "macos")]
fn load_keychain_keys(service: &str) -> Result<KeyMaterial, Failure> {
    let store = offtray_security::secret_store::KeychainSecretStore::new(service);
    let probe = SecretKey::new(offtray_security::keys::DATABASE_KEY_ACCOUNT)
        .map_err(|_| Failure::new("invalid key name"))?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(|_| Failure::new("internal error"))?;
    // The items hold raw bytes; `Corrupt` (not UTF-8) still proves existence.
    let exists = !matches!(rt.block_on(store.get(&probe)), Ok(None));
    if !exists {
        return Err(Failure::new(format!(
            "The keys are not in the Keychain (service {service}). Without them the data cannot be read."
        )));
    }
    KeyMaterial::load_or_create_in_keychain(service)
        .map(|(k, _)| k)
        .map_err(|e| {
            Failure::new(format!(
                "The keys could not be loaded from the Keychain: {e}."
            ))
        })
}

#[cfg(not(target_os = "macos"))]
fn load_keychain_keys(_: &str) -> Result<KeyMaterial, Failure> {
    Err(Failure::new("The Keychain is only available on macOS."))
}

/// Opens the encrypted store of an installation.
pub async fn open_store(
    config: &Config,
    keys: &KeyMaterial,
    clock: Arc<dyn Clock>,
) -> Result<Store, Failure> {
    let store_keys = StoreKeys::new(
        Key256::from_bytes(keys.database_key.expose()).map_err(|_| Failure::new("bad key"))?,
        Key256::from_bytes(keys.blob_key.expose()).map_err(|_| Failure::new("bad key"))?,
    )
    .map_err(|_| Failure::new("The database and blob keys must be independent."))?;
    Store::open(OpenOptions::new(&config.data_dir, store_keys).clock(clock))
        .await
        .map_err(|e| {
            if e.is_key_rejected() {
                Failure::new("The database could not be decrypted with these keys (or it is not encrypted). Check that the keys belong to this data directory.")
            } else if e.is_migration_failure() {
                Failure::new("The database could not be upgraded to this version of the server.")
            } else {
                Failure::new(format!("The database could not be opened ({}).", e.code()))
            }
        })
}

/// The secret store for provider credentials of a headless installation:
/// the Keychain (service `<keys service>.secrets`) or an encrypted file in
/// the data directory whose wrapping key lives in the key directory.
pub async fn secret_store(config: &Config) -> Result<Arc<dyn SecretStore>, Failure> {
    match config.keys.source {
        KeySource::Files => {
            let Some(dir) = &config.keys.key_dir else {
                return Err(Failure::new(
                    "keys.key_dir is not set in the configuration.",
                ));
            };
            let key_file = dir.join(config::SECRET_STORE_KEY_FILE);
            if !key_file.exists() {
                let mut key = zeroize::Zeroizing::new([0u8; 32]);
                offtray_security::tokens::fill_random(key.as_mut())
                    .map_err(|_| Failure::new("The random number generator failed."))?;
                config::write_new_private(&key_file, key.as_ref()).map_err(|e| {
                    Failure::new(format!("Could not create {}: {e}", key_file.display()))
                })?;
            }
            let store =
                FileSecretStore::open(config.data_dir.join(config::SECRET_STORE_FILE), &key_file)
                    .await
                    .map_err(|e| {
                        Failure::new(format!("The secret store could not be opened: {e}."))
                    })?;
            Ok(Arc::new(store))
        }
        KeySource::Keychain => keychain_secrets(config),
    }
}

#[cfg(target_os = "macos")]
#[allow(clippy::unnecessary_wraps)] // same signature as the non-macOS variant
fn keychain_secrets(config: &Config) -> Result<Arc<dyn SecretStore>, Failure> {
    Ok(Arc::new(
        offtray_security::secret_store::KeychainSecretStore::new(format!(
            "{}.secrets",
            config.keychain_service()
        )),
    ))
}

#[cfg(not(target_os = "macos"))]
fn keychain_secrets(_: &Config) -> Result<Arc<dyn SecretStore>, Failure> {
    Err(Failure::new("The Keychain is only available on macOS."))
}

/// Runs a blocking closure off the async thread.
pub async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, Failure> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|_| Failure::new("internal error"))
}

/// Prints `failure` and returns exit code 1.
pub fn report(failure: &Failure) -> i32 {
    crate::console::say(&format!("error: {}", failure.0));
    1
}

/// `path` relative display helper for messages.
pub fn show(path: &Path) -> String {
    path.display().to_string()
}
