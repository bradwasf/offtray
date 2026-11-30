//! Shared test helpers.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, dead_code)]

use std::path::{Path, PathBuf};
use std::sync::Arc;

use offtray_security::clock::{Clock, ManualClock};
use offtray_security::tokens::{b64url, fill_random};

pub fn clock() -> (Arc<ManualClock>, Arc<dyn Clock>) {
    let c = Arc::new(ManualClock::at_test_epoch());
    let d: Arc<dyn Clock> = c.clone();
    (c, d)
}

/// A private (0700) temporary directory removed on drop.
#[derive(Debug)]
pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        let mut rnd = [0u8; 9];
        fill_random(&mut rnd).unwrap();
        let p = std::env::temp_dir().join(format!("offtray-security-{tag}-{}", b64url(&rnd)));
        std::fs::create_dir(&p).unwrap();
        set_mode(&p, 0o700);
        Self(p.canonicalize().unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn join(&self, p: &str) -> PathBuf {
        self.0.join(p)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        // Restore write permission on anything a test locked down.
        let _ = set_mode_recursive(&self.0);
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn set_mode_recursive(p: &Path) -> std::io::Result<()> {
    set_mode(p, 0o700);
    for e in std::fs::read_dir(p)? {
        let e = e?;
        if e.file_type()?.is_dir() {
            set_mode_recursive(&e.path())?;
        }
    }
    Ok(())
}

pub fn set_mode(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

pub fn mode(p: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

/// Writes a file with `mode`.
pub fn write_file(p: &Path, bytes: &[u8], mode_bits: u32) {
    std::fs::write(p, bytes).unwrap();
    set_mode(p, mode_bits);
}

pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

pub fn unhex(s: &str) -> Vec<u8> {
    let s: String = s.split_whitespace().collect();
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

/// Flips the lowest bit of byte `i`.
pub fn flip(buf: &[u8], i: usize) -> Vec<u8> {
    let mut v = buf.to_vec();
    v[i] ^= 0x01;
    v
}
