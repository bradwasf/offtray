//! The configuration file, default locations and file permissions.
//!
//! ```toml
//! data_dir = "/home/owner/.local/share/offtray"
//!
//! [keys]
//! source = "files"            # or "keychain" (macOS)
//! key_dir = "/home/owner/.local/share/offtray.keys"
//! # keychain_service = "app.offtray.server"
//!
//! [listen]
//! address = "127.0.0.1:8484"
//! allow_non_loopback = false
//! # tls_cert = "/etc/offtray/cert.pem"
//! # tls_key = "/etc/offtray/key.pem"
//!
//! [access]
//! origins = []                # e.g. ["https://mail.example.ts.net"]
//! # relying_party_id = "mail.example.ts.net"
//! # trusted_proxies = ["127.0.0.1"]   # a local proxy such as Tailscale Serve
//!
//! [server]
//! demo = false
//! log = "normal"              # quiet | normal | debug
//! # web_root = "/path/to/apps/web/dist"
//!
//! [backup]                    # optional: scheduled local backups
//! # directory = "/backups/offtray"   # outside data_dir; enables the schedule
//! # interval_hours = 24
//! # keep = 7
//! # recipient = "/backups/offtray-recipient.pub"   # encrypt to an offline key
//! ```

use std::fmt::Write as _;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::meta;

/// Default port of `run`.
pub const DEFAULT_PORT: u16 = 8484;
/// Name of the configuration file inside the data directory.
pub const CONFIG_FILE: &str = "offtray.toml";
/// Wrapping key of the file secret store, in the key directory.
pub const SECRET_STORE_KEY_FILE: &str = "secret-store.key";
/// The file secret store, in the data directory (encrypted; its key is not).
pub const SECRET_STORE_FILE: &str = "secrets.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeySource {
    /// Generic passwords in the login keychain (macOS).
    Keychain,
    /// Protected key files (0600) in a 0700 directory outside the data.
    Files,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysConfig {
    pub source: KeySource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_dir: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keychain_service: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListenConfig {
    pub address: SocketAddr,
    #[serde(default)]
    pub allow_non_loopback: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_cert: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tls_key: Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessConfig {
    #[serde(default)]
    pub origins: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relying_party_id: Option<String>,
    /// Exact addresses of reverse proxies in front of the server. Only for
    /// requests from these addresses is the client address taken from
    /// `X-Forwarded-For` (right-most untrusted entry), and only for rate
    /// limiting: never for authentication or the Host/Origin guards.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub trusted_proxies: Vec<std::net::IpAddr>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerConfig {
    #[serde(default)]
    pub demo: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_root: Option<PathBuf>,
}

/// Scheduled local backups (`[backup]`). Off unless `directory` is set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackupConfig {
    /// Where `run` writes scheduled backups (absolute, outside `data_dir`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub directory: Option<PathBuf>,
    /// Hours between backups (1..=720).
    #[serde(default = "BackupConfig::default_interval")]
    pub interval_hours: u32,
    /// Scheduled backups kept; older ones are removed (1..=365).
    #[serde(default = "BackupConfig::default_keep")]
    pub keep: u32,
    /// Encrypt scheduled backups to this recipient public key file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recipient: Option<PathBuf>,
}

impl BackupConfig {
    const fn default_interval() -> u32 {
        24
    }
    const fn default_keep() -> u32 {
        7
    }
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for BackupConfig {
    fn default() -> Self {
        Self {
            directory: None,
            interval_hours: Self::default_interval(),
            keep: Self::default_keep(),
            recipient: None,
        }
    }
}

/// The whole file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub data_dir: PathBuf,
    pub keys: KeysConfig,
    pub listen: ListenConfig,
    #[serde(default)]
    pub access: AccessConfig,
    #[serde(default)]
    pub server: ServerConfig,
    #[serde(default, skip_serializing_if = "BackupConfig::is_default")]
    pub backup: BackupConfig,
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("could not read {path}: {source}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{path} is not valid: {message}")]
    Parse { path: PathBuf, message: String },
    #[error("{0}")]
    Invalid(String),
}

impl Config {
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_owned(),
            source,
        })?;
        let config: Self = toml::from_str(&text).map_err(|e| ConfigError::Parse {
            path: path.to_owned(),
            message: e.message().to_owned(),
        })?;
        config.check()?;
        Ok(config)
    }

    /// Cross-field rules.
    pub fn check(&self) -> Result<(), ConfigError> {
        if !self.data_dir.is_absolute() {
            return Err(ConfigError::Invalid(
                "data_dir must be an absolute path".into(),
            ));
        }
        match self.keys.source {
            KeySource::Files => {
                let Some(dir) = &self.keys.key_dir else {
                    return Err(ConfigError::Invalid(
                        "keys.key_dir is required when keys.source = \"files\"".into(),
                    ));
                };
                if !dir.is_absolute() {
                    return Err(ConfigError::Invalid(
                        "keys.key_dir must be an absolute path".into(),
                    ));
                }
                if dir.starts_with(&self.data_dir) || self.data_dir.starts_with(dir) {
                    return Err(ConfigError::Invalid(
                        "keys.key_dir must be outside data_dir (and must not contain it)".into(),
                    ));
                }
            }
            KeySource::Keychain => {
                if !cfg!(target_os = "macos") {
                    return Err(ConfigError::Invalid(
                        "keys.source = \"keychain\" is only available on macOS".into(),
                    ));
                }
            }
        }
        if self.listen.tls_cert.is_some() != self.listen.tls_key.is_some() {
            return Err(ConfigError::Invalid(
                "listen.tls_cert and listen.tls_key go together".into(),
            ));
        }
        if let Some(level) = &self.server.log
            && crate::logging::Verbosity::parse(level).is_none()
        {
            return Err(ConfigError::Invalid(
                "server.log must be quiet, normal or debug".into(),
            ));
        }
        self.check_backup()
    }

    fn check_backup(&self) -> Result<(), ConfigError> {
        let b = &self.backup;
        if !(1..=720).contains(&b.interval_hours) {
            return Err(ConfigError::Invalid(
                "backup.interval_hours must be between 1 and 720".into(),
            ));
        }
        if !(1..=365).contains(&b.keep) {
            return Err(ConfigError::Invalid(
                "backup.keep must be between 1 and 365".into(),
            ));
        }
        if let Some(dir) = &b.directory {
            if !dir.is_absolute() {
                return Err(ConfigError::Invalid(
                    "backup.directory must be an absolute path".into(),
                ));
            }
            if dir.starts_with(&self.data_dir) || self.data_dir.starts_with(dir) {
                return Err(ConfigError::Invalid(
                    "backup.directory must be outside data_dir (and must not contain it)".into(),
                ));
            }
        }
        if b.recipient.as_ref().is_some_and(|r| !r.is_absolute()) {
            return Err(ConfigError::Invalid(
                "backup.recipient must be an absolute path".into(),
            ));
        }
        if b.recipient.is_some() && b.directory.is_none() {
            return Err(ConfigError::Invalid(
                "backup.recipient needs backup.directory".into(),
            ));
        }
        Ok(())
    }

    pub fn keychain_service(&self) -> String {
        self.keys
            .keychain_service
            .clone()
            .unwrap_or_else(|| meta::SERVICE_LABEL.to_owned())
    }

    /// The commented TOML written by `init`.
    pub fn to_commented_toml(&self) -> String {
        let q = |p: &Path| toml_string(&p.display().to_string());
        let mut s = String::new();
        s.push_str("# Offtray server configuration (written by `offtray-server init`).\n");
        s.push_str(
            "# Reference: crates/offtray-server/README.md. No secrets live in this file.\n\n",
        );
        s.push_str("# Where the encrypted database, the blob store and this file live (0700).\n");
        let _ = writeln!(s, "data_dir = {}\n", q(&self.data_dir));
        s.push_str("[keys]\n");
        s.push_str(
            "# Database key, blob key and server secret: three independent 256-bit values.\n",
        );
        match self.keys.source {
            KeySource::Keychain => {
                s.push_str(
                    "# Kept in the macOS login keychain (generic passwords of this service).\n",
                );
                s.push_str("source = \"keychain\"\n");
                let _ = writeln!(
                    s,
                    "keychain_service = {}\n",
                    toml_string(&self.keychain_service())
                );
            }
            KeySource::Files => {
                s.push_str("# Kept in protected files (0600) in this directory (0700), apart from the data.\n");
                s.push_str("# Back it up separately: without the keys the data cannot be read.\n");
                s.push_str("source = \"files\"\n");
                if let Some(d) = &self.keys.key_dir {
                    let _ = writeln!(s, "key_dir = {}\n", q(d));
                }
            }
        }
        s.push_str("[listen]\n");
        s.push_str(
            "# Loopback only by default. Another address also needs allow_non_loopback = true,\n",
        );
        s.push_str("# and other devices must use an origin you registered (see [access]).\n");
        let _ = writeln!(
            s,
            "address = {}",
            toml_string(&self.listen.address.to_string())
        );
        let _ = writeln!(s, "allow_non_loopback = {}", self.listen.allow_non_loopback);
        s.push_str("# Built-in HTTPS (TLS 1.3, hybrid post-quantum key exchange preferred):\n");
        s.push_str(
            "# tls_cert = \"/path/to/fullchain.pem\"\n# tls_key = \"/path/to/privkey.pem\"\n\n",
        );
        s.push_str("[access]\n");
        s.push_str(
            "# Exact HTTPS origins that may reach this server, e.g. through Tailscale Serve:\n",
        );
        s.push_str("# origins = [\"https://mail.example.ts.net\"]\n");
        s.push_str(
            "# relying_party_id = \"mail.example.ts.net\"   # enables passkeys on those origins\n",
        );
        s.push_str("# Used only until origins are set from the web UI (Settings > Hosting).\n");
        s.push_str("origins = []\n");
        s.push_str(
            "# Reverse proxies in front of this server (exact addresses). Behind a proxy every\n",
        );
        s.push_str(
            "# client arrives from the proxy's address and shares its rate limits; list the proxy\n",
        );
        s.push_str(
            "# here (for Tailscale Serve or a local reverse proxy: \"127.0.0.1\") so limits apply\n",
        );
        s.push_str(
            "# per client again. Used for rate limiting only, never to authenticate anyone.\n",
        );
        s.push_str(
            "# Trade-off: trusting 127.0.0.1 also lets any local process choose its own client\n",
        );
        s.push_str(
            "# key with X-Forwarded-For. That only splits the limits per claimed client: the\n",
        );
        s.push_str(
            "# global limits still apply, so guessing stays bounded. The proxy must limit\n",
        );
        s.push_str("# connections itself (every client shares its address here).\n");
        s.push_str("# trusted_proxies = [\"127.0.0.1\"]\n\n");
        s.push_str("[server]\n");
        s.push_str("# Start with two synthetic demo accounts when there are none.\n");
        let _ = writeln!(s, "demo = {}", self.server.demo);
        s.push_str("# Log verbosity on stderr: quiet, normal or debug. Logs never contain mail or secrets.\n");
        s.push_str("log = \"normal\"\n\n");
        self.backup_toml(&mut s);
        s
    }

    /// The `[backup]` part of [`Self::to_commented_toml`].
    fn backup_toml(&self, s: &mut String) {
        let q = |p: &Path| toml_string(&p.display().to_string());
        s.push_str("# Scheduled backups while `run` is running (off until directory is set).\n");
        s.push_str(
            "# Keys and provider credentials are never included: back the keys up separately.\n",
        );
        s.push_str("# [backup]\n");
        s.push_str("# directory = \"/absolute/path/outside/the/data/dir\"\n");
        s.push_str("# interval_hours = 24\n");
        s.push_str("# keep = 7\n");
        s.push_str(
            "# Encrypt each backup to an offline recipient key (`offtray-server backup-key`):\n",
        );
        s.push_str("# recipient = \"/absolute/path/to/recipient.pub\"\n");
        if let Some(dir) = &self.backup.directory {
            s.push_str("[backup]\n");
            let _ = writeln!(s, "directory = {}", q(dir));
            let _ = writeln!(s, "interval_hours = {}", self.backup.interval_hours);
            let _ = writeln!(s, "keep = {}", self.backup.keep);
            if let Some(r) = &self.backup.recipient {
                let _ = writeln!(s, "recipient = {}", q(r));
            }
        }
    }
}

fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04X}", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// The current user's home directory.
fn home() -> Option<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// The default data directory: `~/Library/Application Support/app.offtray.server`
/// on macOS, `$XDG_DATA_HOME/offtray` (default `~/.local/share/offtray`)
/// elsewhere.
pub fn default_data_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        return home().map(|h| {
            h.join("Library")
                .join("Application Support")
                .join(meta::SERVICE_LABEL)
        });
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| home().map(|h| h.join(".local").join("share")))?;
    Some(base.join(meta::PRODUCT_SLUG))
}

/// The default key directory for `data_dir`: a sibling named
/// `<data dir>.keys` (outside the data directory, never inside it).
pub fn default_key_dir(data_dir: &Path) -> PathBuf {
    let mut name = data_dir.file_name().map_or_else(
        || std::ffi::OsString::from(meta::PRODUCT_SLUG),
        std::ffi::OsStr::to_os_string,
    );
    name.push(".keys");
    data_dir.with_file_name(name)
}

/// The Keychain service for `data_dir`: the service label for the default
/// directory, a per-directory suffix otherwise (two installations never
/// share keys).
pub fn default_keychain_service(data_dir: &Path) -> String {
    if default_data_dir().as_deref() == Some(data_dir) {
        return meta::SERVICE_LABEL.to_owned();
    }
    let digest = offtray_security::tokens::sha384(data_dir.display().to_string().as_bytes());
    let suffix = digest[..4].iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!("{}.{suffix}", meta::SERVICE_LABEL)
}

/// Makes `path` an absolute path (relative to the current directory).
pub fn absolute(path: &Path) -> std::io::Result<PathBuf> {
    std::path::absolute(path)
}

/// Creates `dir` (and parents) and makes it 0700.
pub fn ensure_private_dir(dir: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
    if !dir.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
}

/// Writes a new file with mode 0600, refusing to replace an existing one.
pub fn write_new_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt as _;
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Mode bits of `path` (without the file type).
pub fn mode(path: &Path) -> std::io::Result<u32> {
    use std::os::unix::fs::PermissionsExt as _;
    Ok(std::fs::metadata(path)?.permissions().mode() & 0o777)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_config_parses_back() {
        let c = Config {
            data_dir: PathBuf::from("/srv/off \"tray\""),
            keys: KeysConfig {
                source: KeySource::Files,
                key_dir: Some(PathBuf::from("/srv/keys")),
                keychain_service: None,
            },
            listen: ListenConfig {
                address: SocketAddr::from(([127, 0, 0, 1], DEFAULT_PORT)),
                allow_non_loopback: false,
                tls_cert: None,
                tls_key: None,
            },
            access: AccessConfig::default(),
            server: ServerConfig {
                demo: true,
                log: Some("normal".into()),
                web_root: None,
            },
            backup: BackupConfig::default(),
        };
        let text = c.to_commented_toml();
        let back: Option<Config> = toml::from_str(&text).ok();
        assert_eq!(back.as_ref(), Some(&c));
        let mut with_backup = c.clone();
        with_backup.backup = BackupConfig {
            directory: Some(PathBuf::from("/srv/backups")),
            interval_hours: 12,
            keep: 3,
            recipient: Some(PathBuf::from("/srv/recipient.pub")),
        };
        assert!(with_backup.check().is_ok());
        let back: Option<Config> = toml::from_str(&with_backup.to_commented_toml()).ok();
        assert_eq!(back.as_ref(), Some(&with_backup));
        let mut inside = with_backup.clone();
        inside.backup.directory = Some(PathBuf::from("/srv/off \"tray\"/b"));
        assert!(inside.check().is_err());
        let mut zero = with_backup;
        zero.backup.keep = 0;
        assert!(zero.check().is_err());
        let back: Option<Config> = toml::from_str(&text).ok();
        assert_eq!(back.as_ref(), Some(&c));
        assert!(c.check().is_ok());
    }

    #[test]
    fn key_dir_is_outside_data() {
        let k = default_key_dir(Path::new("/home/u/.local/share/offtray"));
        assert_eq!(k, PathBuf::from("/home/u/.local/share/offtray.keys"));
        assert!(!k.starts_with("/home/u/.local/share/offtray/"));
    }
}
