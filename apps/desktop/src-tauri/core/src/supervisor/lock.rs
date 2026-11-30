//! Single-instance lock, server pid record and stale-server cleanup.
//!
//! The lock is an exclusive, non-blocking `flock` on a file in the data
//! directory, held for the app's lifetime and released by the kernel if the
//! app dies. Rust opens files with `O_CLOEXEC`, so the server never inherits
//! it. A pid + process-start-time record lets the next launch terminate a
//! server orphaned by a crashed app without risking a reused pid.

use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::state::Signal;

#[derive(Debug)]
pub struct InstanceLock {
    _file: File,
}

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another instance holds the lock")]
    AlreadyLocked,
    #[error("lock file: {0}")]
    Io(#[from] io::Error),
}

impl InstanceLock {
    pub fn acquire(path: &Path) -> Result<Self, LockError> {
        use std::os::unix::fs::OpenOptionsExt as _;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(LockError::AlreadyLocked),
            Err(TryLockError::Error(e)) => Err(LockError::Io(e)),
        }
    }
}

/// Identity of a server process.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PidRecord {
    pub pid: i32,
    pub start_seconds: u64,
    pub start_microseconds: u64,
}

impl PidRecord {
    pub fn for_pid(inspector: &dyn ProcessInspector, pid: i32) -> Option<Self> {
        inspector.start_time(pid).map(|(s, us)| Self {
            pid,
            start_seconds: s,
            start_microseconds: us,
        })
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        crate::layout::write_json(path, self)
    }

    pub fn load(path: &Path) -> Option<Self> {
        let bytes = std::fs::read(path).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// Process inspection and signalling, abstracted for tests.
pub trait ProcessInspector: Send + Sync {
    /// Start time `(seconds, microseconds)` of a live process.
    fn start_time(&self, pid: i32) -> Option<(u64, u64)>;
    fn signal(&self, pid: i32, signal: Signal) -> bool;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemInspector;

impl ProcessInspector for SystemInspector {
    fn start_time(&self, pid: i32) -> Option<(u64, u64)> {
        if pid <= 1 {
            return None;
        }
        let info = libproc::proc_pid::pidinfo::<libproc::bsd_info::BSDInfo>(pid, 0).ok()?;
        // A zombie still has an entry; treat it as gone.
        if info.pbi_status == 5 {
            return None;
        }
        Some((info.pbi_start_tvsec, info.pbi_start_tvusec))
    }

    fn signal(&self, pid: i32, signal: Signal) -> bool {
        let Some(pid) = rustix::process::Pid::from_raw(pid) else {
            return false;
        };
        let sig = match signal {
            Signal::Term => rustix::process::Signal::TERM,
            Signal::Kill => rustix::process::Signal::KILL,
        };
        rustix::process::kill_process(pid, sig).is_ok()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReapOutcome {
    NoRecord,
    NotRunning,
    /// The pid now belongs to a different process; it was left alone.
    PidReused,
    Terminated,
    Killed,
    Survived,
}

/// Stops a server left running by a previous app instance that crashed. Only
/// a process whose pid *and* start time match the record is signalled.
/// Blocking; call off the async runtime. Removes the record when done.
pub fn reap_stale_server(
    record_path: &Path,
    inspector: &dyn ProcessInspector,
    term_wait: Duration,
    kill_wait: Duration,
) -> ReapOutcome {
    let Some(record) = PidRecord::load(record_path) else {
        let _ = std::fs::remove_file(record_path);
        return ReapOutcome::NoRecord;
    };
    let outcome = reap(&record, inspector, term_wait, kill_wait);
    let _ = std::fs::remove_file(record_path);
    outcome
}

fn reap(
    record: &PidRecord,
    inspector: &dyn ProcessInspector,
    term_wait: Duration,
    kill_wait: Duration,
) -> ReapOutcome {
    let Some(start) = inspector.start_time(record.pid) else {
        return ReapOutcome::NotRunning;
    };
    if start != (record.start_seconds, record.start_microseconds) {
        return ReapOutcome::PidReused;
    }
    inspector.signal(record.pid, Signal::Term);
    if wait_gone(record, inspector, term_wait) {
        return ReapOutcome::Terminated;
    }
    inspector.signal(record.pid, Signal::Kill);
    if wait_gone(record, inspector, kill_wait) {
        ReapOutcome::Killed
    } else {
        ReapOutcome::Survived
    }
}

fn wait_gone(record: &PidRecord, inspector: &dyn ProcessInspector, limit: Duration) -> bool {
    let deadline = Instant::now() + limit;
    loop {
        if inspector.start_time(record.pid)
            != Some((record.start_seconds, record.start_microseconds))
        {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use std::collections::HashMap;
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct FakeInspector {
        procs: Mutex<HashMap<i32, (u64, u64)>>,
        signals: Mutex<Vec<(i32, Signal)>>,
        dies_on: Option<Signal>,
    }

    impl ProcessInspector for FakeInspector {
        fn start_time(&self, pid: i32) -> Option<(u64, u64)> {
            self.procs.lock().unwrap().get(&pid).copied()
        }
        fn signal(&self, pid: i32, signal: Signal) -> bool {
            self.signals.lock().unwrap().push((pid, signal));
            if self.dies_on == Some(signal)
                || (self.dies_on == Some(Signal::Term) && signal == Signal::Kill)
            {
                self.procs.lock().unwrap().remove(&pid);
            }
            true
        }
    }

    fn record(dir: &Path, pid: i32, start: (u64, u64)) -> std::path::PathBuf {
        let path = dir.join("server.pid");
        PidRecord {
            pid,
            start_seconds: start.0,
            start_microseconds: start.1,
        }
        .save(&path)
        .unwrap();
        path
    }

    #[test]
    fn reaper_matrix() {
        let dir = tempfile::tempdir().unwrap();
        let short = Duration::from_millis(60);
        // No record.
        let fake = FakeInspector::default();
        assert_eq!(
            reap_stale_server(&dir.path().join("none"), &fake, short, short),
            ReapOutcome::NoRecord
        );
        // Not running.
        let p = record(dir.path(), 4242, (10, 20));
        assert_eq!(
            reap_stale_server(&p, &fake, short, short),
            ReapOutcome::NotRunning
        );
        assert!(!p.exists());
        // Pid reused by another process: never signalled.
        fake.procs.lock().unwrap().insert(4242, (99, 0));
        let p = record(dir.path(), 4242, (10, 20));
        assert_eq!(
            reap_stale_server(&p, &fake, short, short),
            ReapOutcome::PidReused
        );
        assert!(fake.signals.lock().unwrap().is_empty());
        // Terminated by SIGTERM.
        let fake = FakeInspector {
            dies_on: Some(Signal::Term),
            ..Default::default()
        };
        fake.procs.lock().unwrap().insert(4242, (10, 20));
        let p = record(dir.path(), 4242, (10, 20));
        assert_eq!(
            reap_stale_server(&p, &fake, short, short),
            ReapOutcome::Terminated
        );
        // Needs SIGKILL.
        let fake = FakeInspector {
            dies_on: Some(Signal::Kill),
            ..Default::default()
        };
        fake.procs.lock().unwrap().insert(4242, (10, 20));
        let p = record(dir.path(), 4242, (10, 20));
        assert_eq!(
            reap_stale_server(&p, &fake, short, short),
            ReapOutcome::Killed
        );
        assert_eq!(
            *fake.signals.lock().unwrap(),
            vec![(4242, Signal::Term), (4242, Signal::Kill)]
        );
    }

    #[test]
    fn instance_lock_is_exclusive() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("instance.lock");
        let first = InstanceLock::acquire(&path).unwrap();
        assert!(matches!(
            InstanceLock::acquire(&path),
            Err(LockError::AlreadyLocked)
        ));
        drop(first);
        assert!(InstanceLock::acquire(&path).is_ok());
    }

    #[test]
    fn system_inspector_sees_this_process() {
        let me = i32::try_from(std::process::id()).unwrap();
        let start = SystemInspector.start_time(me).unwrap();
        assert!(start.0 > 0);
        assert!(SystemInspector.start_time(0).is_none());
    }
}
