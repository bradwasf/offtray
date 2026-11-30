//! Filesystem helpers for private files: ownership and permission checks,
//! atomic 0600 writes, 0700 directories. Unix only (the server ships for
//! macOS and Linux); other platforms refuse.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::tokens::{b64url, fill_random};

/// Why a file failed [`check_private_file`].
#[derive(Debug)]
pub(crate) enum FileCheck {
    NotFound,
    NotRegular,
    Insecure,
    WrongOwner,
    Io(io::Error),
}

/// The file must be a regular file (not a symlink), owned by the current
/// user, with no group or other permission bits.
#[cfg(unix)]
pub(crate) fn check_private_file(path: &Path) -> Result<fs::Metadata, FileCheck> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Err(FileCheck::NotFound),
        Err(e) => return Err(FileCheck::Io(e)),
    };
    if !meta.file_type().is_file() {
        return Err(FileCheck::NotRegular);
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(FileCheck::Insecure);
    }
    if meta.uid() != rustix::process::getuid().as_raw() {
        return Err(FileCheck::WrongOwner);
    }
    Ok(meta)
}

#[cfg(not(unix))]
pub(crate) fn check_private_file(_path: &Path) -> Result<fs::Metadata, FileCheck> {
    Err(FileCheck::Io(io::Error::new(
        io::ErrorKind::Unsupported,
        "private file checks need a Unix platform",
    )))
}

/// Creates `dir` and missing parents with mode 0700.
pub(crate) fn create_private_dir_all(dir: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(dir)
}

fn private_open_options() -> OpenOptions {
    let mut o = OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        o.mode(0o600);
    }
    o
}

/// Creates `path` exclusively (fails if it exists) with mode 0600, writes
/// `bytes` and syncs it and its directory.
pub(crate) fn create_new_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = private_open_options().open(path)?;
    let res = f.write_all(bytes).and_then(|()| f.sync_all());
    if let Err(e) = res {
        drop(f);
        let _ = fs::remove_file(path);
        return Err(e);
    }
    sync_dir(path)
}

/// Atomically replaces `path` with `bytes`: a temporary file in the same
/// directory (exclusive, mode 0600), write, fsync, rename, fsync of the
/// directory. The previous content stays intact if any step fails.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = parent(path);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let mut rnd = [0u8; 9];
    fill_random(&mut rnd).map_err(|_| io::Error::other("random number generator failed"))?;
    let tmp = dir.join(format!(".{name}.{}.tmp", b64url(&rnd)));
    let result = (|| {
        let mut f: File = private_open_options().open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    sync_dir(path)
}

fn sync_dir(path: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(parent(path))?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(())
    }
}

/// The directory containing `path` (`.` for a bare file name).
pub(crate) fn parent(path: &Path) -> PathBuf {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Reads at most `max` bytes of a file.
pub(crate) fn read_limited(path: &Path, max: u64) -> io::Result<Vec<u8>> {
    use std::io::Read as _;
    let f = File::open(path)?;
    let mut buf = Vec::new();
    f.take(max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        zeroize::Zeroize::zeroize(&mut buf);
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "file is too large",
        ));
    }
    Ok(buf)
}
