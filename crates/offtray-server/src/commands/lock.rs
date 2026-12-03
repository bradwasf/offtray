//! The instance lock: `server.lock` in the data directory, held with an
//! exclusive advisory lock (`flock`) by `run` and `desktop-host` for as long
//! as they serve, and by `restore` while it replaces the data. A second
//! server on the same directory, or a restore under a running server, is
//! refused instead of corrupting the data. The lock is released by the
//! kernel when the process exits, even after a crash; the empty file stays.

use std::fs::{File, OpenOptions, TryLockError};
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use super::{Failure, show};

/// File name of the lock inside the data directory.
pub const LOCK_FILE: &str = "server.lock";

/// Held while the value lives.
#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

/// Why the lock was not taken.
#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another Offtray server (or restore) is using this data directory")]
    Busy,
    #[error("the lock file could not be opened: {0}")]
    Io(#[from] std::io::Error),
}

/// Takes the lock of `data_dir` (which must exist), without waiting.
pub fn try_acquire(data_dir: &Path) -> Result<InstanceLock, LockError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(data_dir.join(LOCK_FILE))?;
    match file.try_lock() {
        Ok(()) => Ok(InstanceLock { _file: file }),
        Err(TryLockError::WouldBlock) => Err(LockError::Busy),
        Err(TryLockError::Error(e)) => Err(LockError::Io(e)),
    }
}

/// [`try_acquire`] with the operator's message.
pub fn acquire(data_dir: &Path) -> Result<InstanceLock, Failure> {
    try_acquire(data_dir).map_err(|e| match e {
        LockError::Busy => Failure::new(format!(
            "An Offtray server (or a restore) is using {}. Stop it first.",
            show(data_dir)
        )),
        LockError::Io(e) => Failure::new(format!(
            "Could not lock {}: {e}.",
            show(&data_dir.join(LOCK_FILE))
        )),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn a_second_holder_is_refused_until_the_first_is_dropped() {
        let dir = std::env::temp_dir().join(format!(
            "offtray-lock-test-{}",
            offtray_security::tokens::random_id().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        let first = try_acquire(&dir).unwrap();
        assert!(matches!(try_acquire(&dir), Err(LockError::Busy)));
        drop(first);
        assert!(try_acquire(&dir).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
