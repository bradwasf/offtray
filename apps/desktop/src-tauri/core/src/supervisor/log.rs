//! Size-capped, rotating log for the server's stderr. The server must never
//! write secrets to stderr; this writer stores lines as-is, sanitising only
//! control characters so a log viewer cannot be confused.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub struct RotatingLog {
    path: PathBuf,
    max_bytes: u64,
    keep: usize,
    file: Option<File>,
    size: u64,
}

impl RotatingLog {
    pub const DEFAULT_MAX_BYTES: u64 = 2 * 1024 * 1024;
    pub const DEFAULT_KEEP: usize = 2;

    /// `keep` rotated files are kept besides the live one (`.1` .. `.keep`).
    pub fn new(path: impl Into<PathBuf>, max_bytes: u64, keep: usize) -> Self {
        Self {
            path: path.into(),
            max_bytes: max_bytes.max(1024),
            keep,
            file: None,
            size: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn open(&mut self) -> io::Result<&mut File> {
        if self.file.is_none() {
            let file = OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(&self.path)?;
            self.size = file.metadata().map_or(0, |m| m.len());
            self.file = Some(file);
        }
        self.file
            .as_mut()
            .ok_or_else(|| io::Error::other("log file unavailable"))
    }

    fn rotate(&mut self) -> io::Result<()> {
        self.file = None;
        for i in (1..=self.keep).rev() {
            let from = if i == 1 {
                self.path.clone()
            } else {
                self.rotated(i - 1)
            };
            if from.exists() {
                fs::rename(&from, self.rotated(i))?;
            }
        }
        if self.keep == 0 {
            let _ = fs::remove_file(&self.path);
        }
        self.size = 0;
        Ok(())
    }

    fn rotated(&self, i: usize) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{i}"));
        PathBuf::from(name)
    }

    /// Appends one line (a newline is added).
    pub fn write_line(&mut self, line: &[u8]) -> io::Result<()> {
        let text = String::from_utf8_lossy(line);
        let clean: String = text
            .chars()
            .map(|c| {
                if c.is_control() && c != '\t' {
                    '\u{FFFD}'
                } else {
                    c
                }
            })
            .collect();
        let needed = clean.len() as u64 + 1;
        if self.size > 0 && self.size + needed > self.max_bytes {
            self.rotate()?;
        }
        let file = self.open()?;
        file.write_all(clean.as_bytes())?;
        file.write_all(b"\n")?;
        self.size += needed;
        Ok(())
    }

    /// Paths of the live log and the rotated ones that exist.
    pub fn files(&self) -> Vec<PathBuf> {
        std::iter::once(self.path.clone())
            .chain((1..=self.keep).map(|i| self.rotated(i)))
            .filter(|p| p.exists())
            .collect()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn rotates_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let mut log = RotatingLog::new(dir.path().join("server.log"), 1024, 2);
        let line = [b'x'; 100];
        for _ in 0..50 {
            log.write_line(&line).unwrap();
        }
        let files = log.files();
        assert_eq!(files.len(), 3);
        for f in files {
            let len = fs::metadata(&f).unwrap().len();
            assert!(len <= 1024, "{} is {len}", f.display());
            assert_eq!(crate::layout::DataLayout::mode(&f), Some(0o600));
        }
        log.write_line(b"a\x1b[31mred\x07").unwrap();
        let content = fs::read_to_string(dir.path().join("server.log")).unwrap();
        assert!(content.ends_with("a\u{FFFD}[31mred\u{FFFD}\n"));
    }
}
