//! Scheduled local backups while `run` serves (`[backup]` in the
//! configuration): one timer, armed for the next due time and nothing in
//! between (no polling); the work runs on the blocking pool, which runs at
//! the utility `QoS` class on macOS (see `qos`).
//!
//! Each backup is a new entry in `backup.directory` named
//! `offtray-backup-YYYYMMDDTHHMMSSZ` (a backup directory) or
//! `offtray-backup-YYYYMMDDTHHMMSSZ.otbk` (encrypted to `backup.recipient`).
//! The next one is due `interval_hours` after the newest existing entry, so
//! a restart neither skips nor repeats one. After a success, entries of
//! exactly that form beyond the newest `keep` are removed; nothing else in
//! the directory is ever touched. A failure is logged (without paths) and
//! retried after an hour, or the interval if shorter.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::Instant;
use offtray_contracts::provider::Clock;
use offtray_security::redact::SecurityEvent;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::backup::write_scheduled_backup;
use super::backup_key::read_recipient_public_key;
use super::{Failure, show};
use crate::config::BackupConfig;
use crate::state::AppState;

const PREFIX: &str = "offtray-backup-";
/// Extension of encrypted backup archives.
pub const ARCHIVE_EXT: &str = "otbk";

/// A validated schedule.
#[derive(Clone)]
pub struct Schedule {
    pub directory: PathBuf,
    pub interval: Duration,
    pub keep: usize,
    recipient: Option<Vec<u8>>,
}

impl std::fmt::Debug for Schedule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Schedule")
            .field("interval", &self.interval)
            .field("keep", &self.keep)
            .field("encrypted", &self.recipient.is_some())
            .finish_non_exhaustive()
    }
}

impl Schedule {
    /// `None` when scheduled backups are off. Creates the directory (0700)
    /// and loads the recipient key, so a bad setting fails at start.
    pub fn from_config(config: &BackupConfig) -> Result<Option<Self>, Failure> {
        let Some(directory) = config.directory.clone() else {
            return Ok(None);
        };
        crate::config::ensure_private_dir(&directory).map_err(|e| {
            Failure::new(format!(
                "The backup directory {} cannot be created: {e}.",
                show(&directory)
            ))
        })?;
        let recipient = config
            .recipient
            .as_deref()
            .map(read_recipient_public_key)
            .transpose()?;
        Ok(Some(Self {
            directory,
            interval: Duration::from_secs(u64::from(config.interval_hours) * 3600),
            keep: usize::try_from(config.keep).unwrap_or(usize::MAX),
            recipient,
        }))
    }

    pub fn encrypted(&self) -> bool {
        self.recipient.is_some()
    }
}

/// `YYYYMMDDTHHMMSSZ` of `t` (UTC).
pub fn label(t: Instant) -> String {
    let s = t.to_string(); // 2026-12-02T17:34:00.123Z
    let digits: String = s
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == 'T')
        .take(15)
        .collect();
    format!("{digits}Z")
}

/// The time of a scheduled backup entry name, if it is one.
pub fn parse_name(name: &str) -> Option<Instant> {
    let rest = name.strip_prefix(PREFIX)?;
    let stamp = rest
        .strip_suffix(&format!(".{ARCHIVE_EXT}"))
        .unwrap_or(rest);
    let b = stamp.as_bytes();
    if b.len() != 16
        || b[8] != b'T'
        || b[15] != b'Z'
        || !b[..8].iter().chain(&b[9..15]).all(u8::is_ascii_digit)
    {
        return None;
    }
    Instant::parse(&format!(
        "{}-{}-{}T{}:{}:{}Z",
        &stamp[0..4],
        &stamp[4..6],
        &stamp[6..8],
        &stamp[9..11],
        &stamp[11..13],
        &stamp[13..15]
    ))
    .ok()
}

/// Scheduled entries in `dir`, newest first.
pub fn entries(dir: &Path) -> Vec<(Instant, PathBuf)> {
    let mut out: Vec<(Instant, PathBuf)> = std::fs::read_dir(dir).map_or_else(
        |_| Vec::new(),
        |it| {
            it.flatten()
                .filter_map(|e| {
                    let name = e.file_name();
                    let name = name.to_str()?;
                    let time = parse_name(name)?;
                    let kind = e.file_type().ok()?;
                    // Older versions wrote directory backups in place. An
                    // interrupted one must not delay the next backup or count
                    // toward retention. This checks completion, not integrity.
                    if Path::new(name)
                        .extension()
                        .is_some_and(|ext| ext == ARCHIVE_EXT)
                    {
                        if !kind.is_file() {
                            return None;
                        }
                    } else {
                        if !kind.is_dir() {
                            return None;
                        }
                        let mac = e.path().join(offtray_storage::backup::MANIFEST_MAC_FILE);
                        let meta = mac.symlink_metadata().ok()?;
                        // HMAC-SHA-512 in lowercase hexadecimal, then a newline.
                        if !meta.is_file() || meta.len() != 129 {
                            return None;
                        }
                    }
                    Some((time, e.path()))
                })
                .collect()
        },
    );
    out.sort_by_key(|e| std::cmp::Reverse(e.0));
    out
}

/// Removes scheduled entries beyond the newest `keep`. Returns the count.
pub fn prune(dir: &Path, keep: usize) -> usize {
    let mut removed = 0;
    for (_, path) in entries(dir).into_iter().skip(keep) {
        let ok = if path.is_dir() {
            std::fs::remove_dir_all(&path).is_ok()
        } else {
            std::fs::remove_file(&path).is_ok()
        };
        removed += usize::from(ok);
    }
    removed
}

/// How long until the next backup is due.
pub fn wait_until_due(dir: &Path, interval: Duration, now: Instant) -> Duration {
    let Some((newest, _)) = entries(dir).into_iter().next() else {
        return Duration::ZERO;
    };
    let due = newest.checked_add(interval).unwrap_or(now);
    due.duration_since(now).unwrap_or(Duration::ZERO)
}

/// Announces the schedule on the console and runs it until `shutdown`.
pub fn start(
    schedule: Schedule,
    state: Arc<AppState>,
    clock: Arc<dyn Clock>,
    shutdown: &CancellationToken,
) -> JoinHandle<()> {
    crate::console::say(&format!(
        "Scheduled backups: every {} h into {}{}, keeping {}.",
        schedule.interval.as_secs() / 3600,
        show(&schedule.directory),
        if schedule.encrypted() {
            " (encrypted to the recipient key)"
        } else {
            ""
        },
        schedule.keep
    ));
    spawn(schedule, state, clock, shutdown.clone())
}

/// Runs the schedule until `shutdown`.
pub fn spawn(
    schedule: Schedule,
    state: Arc<AppState>,
    clock: Arc<dyn Clock>,
    shutdown: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let retry = schedule.interval.min(Duration::from_secs(3600));
        let mut wait = {
            let (dir, interval, now) = (schedule.directory.clone(), schedule.interval, clock.now());
            tokio::task::spawn_blocking(move || wait_until_due(&dir, interval, now))
                .await
                .unwrap_or(Duration::ZERO)
        };
        loop {
            tokio::select! {
                () = shutdown.cancelled() => return,
                () = tokio::time::sleep(wait) => {}
            }
            let now = clock.now();
            let mut name = format!("{PREFIX}{}", label(now));
            if schedule.encrypted() {
                name.push('.');
                name.push_str(ARCHIVE_EXT);
            }
            let out = schedule.directory.join(name);
            let started = std::time::Instant::now();
            let Ok(written) =
                write_scheduled_backup(&state.store, &out, schedule.recipient.clone()).await
            else {
                tracing::warn!(
                    target: "offtray_server::backup",
                    retry_s = retry.as_secs(),
                    "scheduled backup failed; run `offtray-server backup` by hand to see why"
                );
                wait = retry;
                continue;
            };
            state.auth.record(SecurityEvent::BackupCreated).await;
            let (dir, keep) = (schedule.directory.clone(), schedule.keep);
            let removed = tokio::task::spawn_blocking(move || prune(&dir, keep))
                .await
                .unwrap_or(0);
            tracing::info!(
                target: "offtray_server::backup",
                files = written.manifest.files.len(),
                bytes = written.bytes,
                encrypted = written.encrypted_to.is_some(),
                removed,
                ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
                "scheduled backup written"
            );
            wait = schedule.interval;
        }
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn names_round_trip_and_only_ours_match() {
        let t = Instant::parse("2026-12-02T17:34:05.678Z").unwrap();
        assert_eq!(label(t), "20261202T173405Z");
        let back = parse_name("offtray-backup-20261202T173405Z").unwrap();
        assert_eq!(back.to_string(), "2026-12-02T17:34:05.000Z");
        assert!(parse_name("offtray-backup-20261202T173405Z.otbk").is_some());
        for bad in [
            "offtray-backup-20261202T173405Z.tar",
            "offtray-backup-2026120xT173405Z",
            ".offtray-backup-20261202T173405Z.staging-x",
            "my-photos",
            "offtray-backup-",
        ] {
            assert!(parse_name(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn prunes_only_scheduled_entries_beyond_keep() {
        let dir = std::env::temp_dir().join(format!(
            "offtray-sched-test-{}",
            offtray_security::tokens::random_id().unwrap()
        ));
        std::fs::create_dir(&dir).unwrap();
        for d in ["20261201T000000Z", "20261202T000000Z", "20261203T000000Z"] {
            let path = dir.join(format!("{PREFIX}{d}"));
            std::fs::create_dir(&path).unwrap();
            std::fs::write(path.join("manifest.hmac"), format!("{}\n", "a".repeat(128))).unwrap();
        }
        std::fs::write(dir.join(format!("{PREFIX}20261130T000000Z.otbk")), b"x").unwrap();
        std::fs::write(dir.join("unrelated.txt"), b"x").unwrap();
        // Interruptions before and during the last write must not displace
        // a completed backup or make the next run wait another day.
        let partial = dir.join(format!("{PREFIX}20261203T040000Z"));
        std::fs::create_dir(&partial).unwrap();
        std::fs::write(partial.join("manifest.hmac"), b"abcd").unwrap();
        let empty = dir.join(format!("{PREFIX}20261203T050000Z"));
        std::fs::create_dir(&empty).unwrap();
        let now = Instant::parse("2026-12-03T06:00:00Z").unwrap();
        assert_eq!(
            wait_until_due(&dir, Duration::from_hours(24), now),
            Duration::from_hours(18)
        );
        assert_eq!(prune(&dir, 2), 2);
        let left: Vec<_> = entries(&dir).into_iter().map(|(t, _)| label(t)).collect();
        assert_eq!(left, vec!["20261203T000000Z", "20261202T000000Z"]);
        assert!(dir.join("unrelated.txt").exists());
        assert!(partial.exists());
        assert!(empty.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
