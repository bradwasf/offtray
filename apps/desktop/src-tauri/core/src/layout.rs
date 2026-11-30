//! On-disk layout. Everything lives under one root in Application Support:
//!
//! ```text
//! <root>/                     0700  ~/Library/Application Support/<bundleId>[.dev]/
//!   server/                   0700  the server's data directory (`init.dataDir`);
//!                                   owned by the server, deleted only on request
//!   shell/                    0700  app-owned state
//!     instance.lock                 single-instance flock (app and supervisor)
//!     server.pid                    pid + start time of the running server
//!     state.json              0600  preferred port from the last run
//!     settings.json           0600  app settings (nothing secret)
//!     connections.json        0600  saved connections (no cookies, no secrets)
//!   logs/                     0700
//!     server.log[.1.2]        0600  server stderr, size-capped and rotated
//! ```

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataLayout {
    root: PathBuf,
}

impl DataLayout {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `~/Library/Application Support/<namespace>/`.
    pub fn standard(namespace: &str) -> io::Result<Self> {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
        Ok(Self::new(
            home.join("Library/Application Support").join(namespace),
        ))
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn server_dir(&self) -> PathBuf {
        self.root.join("server")
    }
    pub fn shell_dir(&self) -> PathBuf {
        self.root.join("shell")
    }
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }
    pub fn lock_path(&self) -> PathBuf {
        self.shell_dir().join("instance.lock")
    }
    pub fn pid_path(&self) -> PathBuf {
        self.shell_dir().join("server.pid")
    }
    pub fn state_path(&self) -> PathBuf {
        self.shell_dir().join("state.json")
    }
    pub fn settings_path(&self) -> PathBuf {
        self.shell_dir().join("settings.json")
    }
    pub fn connections_path(&self) -> PathBuf {
        self.shell_dir().join("connections.json")
    }
    pub fn server_log_path(&self) -> PathBuf {
        self.logs_dir().join("server.log")
    }

    /// Creates the directories with mode 0700, tightening existing ones.
    pub fn prepare(&self) -> io::Result<()> {
        for dir in [
            self.root.clone(),
            self.server_dir(),
            self.shell_dir(),
            self.logs_dir(),
        ] {
            fs::create_dir_all(&dir)?;
            fs::set_permissions(&dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }

    /// Mode bits of `path`.
    pub fn mode(path: &Path) -> Option<u32> {
        fs::metadata(path)
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    }
}

/// Writes `bytes` atomically with mode 0600 (temp file + rename).
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent directory"))?;
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
        std::process::id()
    ));
    {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600))?;
    fs::rename(&tmp, path)
}

use std::os::unix::fs::OpenOptionsExt as _;

/// Reads JSON or returns the default when the file is missing or invalid.
pub fn read_json_or_default<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec_pretty(value).map_err(io::Error::other)?;
    write_private(path, &bytes)
}

/// Small supervisor state that survives restarts. Nothing secret.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShellState {
    pub preferred_port: u16,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn prepare_creates_private_directories() {
        let dir = tempfile::tempdir().unwrap();
        let layout = DataLayout::new(dir.path().join("root"));
        layout.prepare().unwrap();
        for d in [
            layout.root().to_path_buf(),
            layout.server_dir(),
            layout.shell_dir(),
            layout.logs_dir(),
        ] {
            assert_eq!(DataLayout::mode(&d), Some(0o700), "{}", d.display());
        }
        fs::set_permissions(layout.root(), fs::Permissions::from_mode(0o755)).unwrap();
        layout.prepare().unwrap();
        assert_eq!(DataLayout::mode(layout.root()), Some(0o700));

        let state = ShellState {
            preferred_port: 4100,
        };
        write_json(&layout.state_path(), &state).unwrap();
        assert_eq!(DataLayout::mode(&layout.state_path()), Some(0o600));
        assert_eq!(
            read_json_or_default::<ShellState>(&layout.state_path()),
            state
        );
        fs::write(layout.state_path(), b"{garbage").unwrap();
        assert_eq!(
            read_json_or_default::<ShellState>(&layout.state_path()),
            ShellState::default()
        );
    }
}
