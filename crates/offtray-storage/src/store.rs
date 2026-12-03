//! The async-friendly store.
//!
//! # Concurrency model
//!
//! SQLite (rusqlite) is synchronous. The [`Store`] never runs it on a Tokio
//! worker thread:
//!
//! - **One writer connection**, guarded by a fair async semaphore with one
//!   permit. A write operation first waits for the permit (asynchronously,
//!   FIFO), then runs its closure on Tokio's blocking pool. At most one
//!   blocking thread is ever busy with writes; queued writers wait as cheap
//!   futures, not as threads.
//! - **A small pool of reader connections** (default 3), opened lazily,
//!   bounded by a semaphore. Each read runs in one deferred read transaction
//!   (a consistent WAL snapshot) on the blocking pool. Readers never block
//!   the writer and the writer never blocks readers (WAL).
//! - **Closures, never futures, inside transactions.** `transaction`,
//!   `commit_sync_batch` and `read` take synchronous closures that run
//!   entirely on the blocking side; no transaction can be held across an
//!   `.await`. Do no network I/O and no long CPU work inside them.
//! - **Dropping the returned future does not cancel the work**: the
//!   closure runs to completion and commits or rolls back as a unit.
//! - **Idle costs nothing**: no background threads or timers. Blocking-pool
//!   threads exit when idle; WAL checkpoints are triggered by WAL size
//!   (SQLite's auto-checkpoint, 1000 pages) at commit time, never by a timer.
//!
//! Other processes may open the same directory: every write transaction is
//! `BEGIN IMMEDIATE` and connections wait up to the busy timeout (5 s).

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, SystemTime};

use offtray_contracts::api::{ConversationListQuery, ConversationPage, StorageStatus, ViewCounts};
use offtray_contracts::domain::{DraftAttachment, SyncProgress};
use offtray_contracts::ids::{AccountId, DraftId};
use offtray_contracts::provider::{Clock, SystemClock};
use rusqlite::{Connection, TransactionBehavior};
use tokio::sync::Semaphore;

use crate::backup;
use crate::blobs::{BlobId, BlobInfo, BlobKind, BlobStore, SyncBlobReader, SyncBlobWriter};
use crate::db::{self, EncryptionInfo, MAIN_DB_FILE, Role};
use crate::error::{Result, StorageError};
use crate::keys::{Key256, StoreKeys};
use crate::migrations::{self, MigrationReport};
use crate::repos::sync::SyncStatePatch;
use crate::tx::{Rx, Tx};

/// How to open a store.
#[derive(Clone)]
pub struct OpenOptions {
    data_dir: PathBuf,
    keys: StoreKeys,
    clock: Arc<dyn Clock>,
    read_connections: usize,
    busy_timeout: Duration,
    cache_kib: (u32, u32),
    migrate_to: Option<i64>,
}

impl fmt::Debug for OpenOptions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OpenOptions")
            .field("read_connections", &self.read_connections)
            .field("busy_timeout", &self.busy_timeout)
            .finish_non_exhaustive()
    }
}

impl OpenOptions {
    /// `data_dir` is created with mode 0700 (and tightened if it exists).
    pub fn new(data_dir: impl Into<PathBuf>, keys: StoreKeys) -> Self {
        Self {
            data_dir: data_dir.into(),
            keys,
            clock: Arc::new(SystemClock),
            read_connections: 3,
            busy_timeout: Duration::from_secs(5),
            cache_kib: (4096, 2048),
            migrate_to: None,
        }
    }

    /// Injected time source (tests).
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    /// Maximum reader connections (1-16, default 3).
    #[must_use]
    pub fn read_connections(mut self, n: usize) -> Self {
        self.read_connections = n.clamp(1, 16);
        self
    }

    /// SQLite page cache per connection in KiB: writer, each reader
    /// (default 4096 and 2048; clamped to 256..=262144). The caches are
    /// most of the store's resident memory under load.
    #[must_use]
    pub fn cache_kib(mut self, writer: u32, reader: u32) -> Self {
        self.cache_kib = (writer.clamp(256, 262_144), reader.clamp(256, 262_144));
        self
    }

    #[must_use]
    pub fn busy_timeout(mut self, timeout: Duration) -> Self {
        self.busy_timeout = timeout;
        self
    }

    /// Stop migrating at `version` (tests of the migration path only).
    #[doc(hidden)]
    #[must_use]
    pub fn migrate_to_for_tests(mut self, version: i64) -> Self {
        self.migrate_to = Some(version);
        self
    }
}

/// Encryption verified at open plus the schema version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageInfo {
    /// Always true for an open store (open fails otherwise).
    pub encrypted: bool,
    /// `"sqlcipher"`.
    pub cipher: String,
    pub schema_version: i64,
    pub encryption: EncryptionInfo,
}

impl StorageInfo {
    /// `ServerStatus.storage`.
    pub fn status(&self) -> StorageStatus {
        StorageStatus {
            encrypted: self.encrypted,
            cipher: self.cipher.clone(),
            schema_version: self.schema_version,
        }
    }
}

/// WAL checkpoint mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckpointMode {
    Passive,
    Full,
    Restart,
    Truncate,
}

/// Result of a checkpoint: (busy, WAL frames, frames checkpointed).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckpointResult {
    pub busy: bool,
    pub log_frames: i64,
    pub checkpointed_frames: i64,
}

/// What a backup wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackupReport {
    pub directory: PathBuf,
    /// The data files (the database and the blob files; not the manifest).
    pub files: Vec<PathBuf>,
    pub bytes: u64,
    pub blob_count: u64,
    /// What `manifest.json` records.
    pub manifest: crate::backup::BackupManifest,
}

/// What an orphan sweep removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepReport {
    /// Registered blobs nothing referenced.
    pub unreferenced: u64,
    /// Sealed files with no registry row.
    pub unregistered_files: u64,
    /// Abandoned temporary files.
    pub temp_files: u64,
}

/// Bytes on disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiskUsage {
    pub database_bytes: u64,
    pub wal_bytes: u64,
    pub shm_bytes: u64,
    pub blob_files: u64,
    pub blob_bytes: u64,
}

struct Inner {
    data_dir: PathBuf,
    db_path: PathBuf,
    db_key: Key256,
    clock: Arc<dyn Clock>,
    busy_timeout: Duration,
    reader_cache_kib: u32,
    writer: Mutex<Option<Connection>>,
    write_gate: Arc<Semaphore>,
    readers: Mutex<Vec<Connection>>,
    read_gate: Arc<Semaphore>,
    blobs: Arc<BlobStore>,
    info: StorageInfo,
    migration: MigrationReport,
    closed: AtomicBool,
}

impl Inner {
    fn now_ms(&self) -> i64 {
        self.clock.now().as_millis()
    }

    fn take_reader(&self) -> Result<Connection> {
        if self.closed.load(Ordering::Acquire) {
            return Err(StorageError::Closed);
        }
        let pooled = self
            .readers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop();
        match pooled {
            Some(c) => Ok(c),
            None => db::open_connection(
                &self.db_path,
                &self.db_key,
                Role::Reader,
                self.busy_timeout,
                self.reader_cache_kib,
            ),
        }
    }

    fn return_reader(&self, conn: Connection) {
        if !self.closed.load(Ordering::Acquire) {
            self.readers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(conn);
        }
    }
}

/// The encrypted local store. Cheap to clone (shared handle).
#[derive(Clone)]
pub struct Store {
    inner: Arc<Inner>,
}

impl fmt::Debug for Store {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Store")
            .field("schema_version", &self.inner.info.schema_version)
            .finish_non_exhaustive()
    }
}

fn blocking_err(_: tokio::task::JoinError) -> StorageError {
    StorageError::Task
}

impl Store {
    /// Open (creating if needed) the encrypted store, verify encryption, run
    /// migrations. Fails with `WrongKey`, `PlaintextDatabase`,
    /// `EncryptionNotActive`, `SchemaTooNew` or `Migration`.
    pub async fn open(options: OpenOptions) -> Result<Self> {
        tokio::task::spawn_blocking(move || Self::open_blocking(options))
            .await
            .map_err(blocking_err)?
    }

    fn open_blocking(o: OpenOptions) -> Result<Self> {
        db::ensure_private_dir(&o.data_dir)?;
        let db_path = o.data_dir.join(MAIN_DB_FILE);
        db::prepare_db_file(&db_path)?;
        let mut writer = db::open_connection(
            &db_path,
            &o.keys.database,
            Role::Writer,
            o.busy_timeout,
            o.cache_kib.0,
        )?;
        let now = o.clock.now().as_millis();
        let migration = migrations::migrate(&mut writer, o.migrate_to, now)?;
        // Push the pages into the main file, then verify what is on disk.
        writer.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))?;
        let encryption = db::verify_encryption(&writer, &db_path)?;
        db::tighten_sidecars(&db_path)?;
        let blobs = Arc::new(BlobStore::open(&o.data_dir, o.keys.blobs.clone())?);
        let info = StorageInfo {
            encrypted: true,
            cipher: "sqlcipher".to_owned(),
            schema_version: migration.to,
            encryption,
        };
        Ok(Self {
            inner: Arc::new(Inner {
                data_dir: o.data_dir,
                db_path,
                db_key: o.keys.database,
                clock: o.clock,
                busy_timeout: o.busy_timeout,
                reader_cache_kib: o.cache_kib.1,
                writer: Mutex::new(Some(writer)),
                write_gate: Arc::new(Semaphore::new(1)),
                readers: Mutex::new(Vec::new()),
                read_gate: Arc::new(Semaphore::new(o.read_connections)),
                blobs,
                info,
                migration,
                closed: AtomicBool::new(false),
            }),
        })
    }

    /// Encryption verified at open and the schema version.
    pub fn info(&self) -> &StorageInfo {
        &self.inner.info
    }

    /// What migrations ran at open.
    pub fn migration(&self) -> &MigrationReport {
        &self.inner.migration
    }

    pub fn data_dir(&self) -> &Path {
        &self.inner.data_dir
    }

    /* ------------------------------------------------------- primitives */

    /// Run `f` with the writer connection on the blocking pool.
    async fn with_writer<T, E, F>(&self, f: F) -> std::result::Result<T, E>
    where
        F: FnOnce(&Inner, &mut Connection) -> std::result::Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StorageError> + Send + 'static,
    {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(StorageError::Closed.into());
        }
        let permit = Arc::clone(&self.inner.write_gate)
            .acquire_owned()
            .await
            .map_err(|_| E::from(StorageError::Closed))?;
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let mut guard = inner.writer.lock().unwrap_or_else(PoisonError::into_inner);
            let conn = guard.as_mut().ok_or(StorageError::Closed)?;
            f(&inner, conn)
        })
        .await
        .map_err(|e| E::from(blocking_err(e)))?
    }

    /// Run `f` atomically in one write transaction (`BEGIN IMMEDIATE`).
    /// If `f` fails nothing is committed. Conversation aggregates touched
    /// inside are recomputed before COMMIT; blob files released inside are
    /// deleted after COMMIT.
    pub async fn transaction<T, E, F>(&self, f: F) -> std::result::Result<T, E>
    where
        F: FnOnce(&Tx<'_>) -> std::result::Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StorageError> + Send + 'static,
    {
        self.with_writer(move |inner, conn| run_transaction(inner, conn, f))
            .await
    }

    /// Apply a sync batch and persist its cursor (and progress) in ONE
    /// transaction: a crash never skips or repeats work. If `apply` fails,
    /// neither the changes nor the cursor are committed.
    pub async fn commit_sync_batch<T, E, F>(
        &self,
        account: AccountId,
        cursor: String,
        progress: Option<SyncProgress>,
        apply: F,
    ) -> std::result::Result<T, E>
    where
        F: FnOnce(&Tx<'_>) -> std::result::Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StorageError> + Send + 'static,
    {
        self.transaction(move |tx| {
            let out = apply(tx)?;
            tx.sync().set_cursor(&account, Some(&cursor))?;
            if let Some(p) = progress {
                tx.sync().update(
                    &account,
                    &SyncStatePatch {
                        progress: Some(Some(p)),
                        ..SyncStatePatch::default()
                    },
                )?;
            }
            Ok(out)
        })
        .await
    }

    /// Run `f` on a consistent read snapshot (pooled reader connection).
    pub async fn read<T, E, F>(&self, f: F) -> std::result::Result<T, E>
    where
        F: FnOnce(&Rx<'_>) -> std::result::Result<T, E> + Send + 'static,
        T: Send + 'static,
        E: From<StorageError> + Send + 'static,
    {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(StorageError::Closed.into());
        }
        let permit = Arc::clone(&self.inner.read_gate)
            .acquire_owned()
            .await
            .map_err(|_| E::from(StorageError::Closed))?;
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            let conn = inner.take_reader()?;
            conn.execute_batch("BEGIN DEFERRED")
                .map_err(|e| E::from(e.into()))?;
            let out = f(&Rx::new(&conn, inner.now_ms()));
            let end = if conn.is_autocommit() {
                Ok(())
            } else {
                conn.execute_batch("COMMIT")
            };
            match end {
                Ok(()) => inner.return_reader(conn),
                Err(_) => drop(conn),
            }
            out
        })
        .await
        .map_err(|e| E::from(blocking_err(e)))?
    }

    /* -------------------------------------------------- common reads */

    pub async fn list_conversations(
        &self,
        query: ConversationListQuery,
    ) -> Result<ConversationPage> {
        self.read(move |rx| rx.conversations().list(&query)).await
    }

    pub async fn view_counts(&self) -> Result<ViewCounts> {
        self.read(|rx| rx.conversations().counts()).await
    }

    /// `ServerStatus.storage`.
    pub fn storage_status(&self) -> StorageStatus {
        self.inner.info.status()
    }

    /* ---------------------------------------------------------- blobs */

    /// Seal `data` into a new blob and register it. Reference it afterwards
    /// in a transaction (e.g. `set_raw_blob`); unreferenced blobs are removed
    /// by `sweep_orphan_blobs`.
    pub async fn put_blob(
        &self,
        account: Option<AccountId>,
        kind: BlobKind,
        data: Vec<u8>,
    ) -> Result<BlobInfo> {
        let mut w = self.blob_writer(account, kind).await?;
        w.write(&data).await?;
        w.finish().await
    }

    /// Streaming writer: memory is bounded by one 256 KiB buffer.
    pub async fn blob_writer(
        &self,
        account: Option<AccountId>,
        kind: BlobKind,
    ) -> Result<BlobWriter> {
        let blobs = Arc::clone(&self.inner.blobs);
        let w = tokio::task::spawn_blocking(move || blobs.create_writer())
            .await
            .map_err(blocking_err)??;
        Ok(BlobWriter {
            store: self.clone(),
            account,
            kind,
            writer: Some(w),
            pending: Vec::new(),
        })
    }

    /// Streaming reader of a registered blob, one authenticated 64 KiB
    /// segment per call.
    pub async fn open_blob(&self, id: &BlobId) -> Result<BlobReader> {
        let probe = id.clone();
        if !self
            .read(move |rx| rx.blobs().is_registered(&probe))
            .await?
        {
            return Err(StorageError::NotFound("blob"));
        }
        let blobs = Arc::clone(&self.inner.blobs);
        let id = id.clone();
        let r = tokio::task::spawn_blocking(move || blobs.open_reader(&id))
            .await
            .map_err(blocking_err)??;
        Ok(BlobReader { reader: Some(r) })
    }

    /// Read a whole blob, refusing ones larger than `max_bytes`.
    pub async fn read_blob(&self, id: &BlobId, max_bytes: u64) -> Result<Vec<u8>> {
        let probe = id.clone();
        let info = self
            .read(move |rx| rx.blobs().info(&probe))
            .await?
            .ok_or(StorageError::NotFound("blob"))?;
        if info.size_bytes > max_bytes {
            return Err(StorageError::BlobTooLarge {
                size: info.size_bytes,
                limit: max_bytes,
            });
        }
        let blobs = Arc::clone(&self.inner.blobs);
        let id = id.clone();
        tokio::task::spawn_blocking(move || {
            let mut r = blobs.open_reader(&id)?;
            let mut out = Vec::with_capacity(usize::try_from(info.size_bytes).unwrap_or(0));
            while let Some(seg) = r.next_segment()? {
                out.extend_from_slice(&seg);
                if out.len() as u64 > max_bytes {
                    return Err(StorageError::BlobTooLarge {
                        size: out.len() as u64,
                        limit: max_bytes,
                    });
                }
            }
            if out.len() as u64 != info.size_bytes {
                return Err(StorageError::BlobIntegrity);
            }
            Ok(out)
        })
        .await
        .map_err(blocking_err)?
    }

    /// Seal `data` into a blob file without registering it (see
    /// [`BlobWriter::seal`]).
    pub async fn seal_blob(
        &self,
        account: Option<AccountId>,
        kind: BlobKind,
        data: Vec<u8>,
    ) -> Result<SealedBlob> {
        let mut w = self.blob_writer(account, kind).await?;
        w.write(&data).await?;
        w.seal().await
    }

    /// Store `data` as a draft attachment (sealed blob) and link it. Does
    /// not bump the draft revision.
    pub async fn add_draft_attachment(
        &self,
        draft: DraftId,
        scope: Option<AccountId>,
        filename: String,
        mime_type: String,
        data: Vec<u8>,
    ) -> Result<DraftAttachment> {
        let d = draft.clone();
        let s = scope.clone();
        let account = self
            .read(move |rx| rx.drafts().get(&d, s.as_ref()))
            .await?
            .ok_or(StorageError::NotFound("draft"))?
            .account_id;
        let blob = self
            .put_blob(Some(account), BlobKind::DraftAttachment, data)
            .await?;
        let id = blob.id.clone();
        let linked = self
            .transaction(move |tx| {
                tx.drafts()
                    .add_attachment(&draft, &filename, &mime_type, &id, scope.as_ref())
            })
            .await;
        if linked.is_err() {
            let id = blob.id.clone();
            let _ = self
                .transaction(move |tx| tx.blobs().delete(&id).map(|_| ()))
                .await;
        }
        linked
    }

    /// Remove registered blobs nothing references, sealed files with no
    /// registry row, and abandoned temp files, all older than `older_than`
    /// (a blob is written before anything references it, so keep this well
    /// above the longest write-then-reference gap; one hour is a good default).
    pub async fn sweep_orphan_blobs(&self, older_than: Duration) -> Result<SweepReport> {
        let cutoff_ms = self
            .inner
            .now_ms()
            .saturating_sub(i64::try_from(older_than.as_millis()).unwrap_or(i64::MAX));
        let unreferenced = self
            .transaction(move |tx| {
                let ids = tx.blobs().unreferenced(cutoff_ms)?;
                for id in &ids {
                    crate::repos::blobs::forget(tx, id)?;
                }
                Ok::<_, StorageError>(ids.len() as u64)
            })
            .await?;
        let cutoff = SystemTime::now()
            .checked_sub(older_than)
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let blobs = Arc::clone(&self.inner.blobs);
        let files = tokio::task::spawn_blocking(move || blobs.list_files())
            .await
            .map_err(blocking_err)??;
        let old: Vec<BlobId> = files
            .into_iter()
            .filter(|(_, mtime)| *mtime < cutoff)
            .map(|(id, _)| id)
            .collect();
        let unregistered = self
            .read(move |rx| {
                let mut out = Vec::new();
                for id in old {
                    if !rx.blobs().is_registered(&id)? {
                        out.push(id);
                    }
                }
                Ok::<_, StorageError>(out)
            })
            .await?;
        let n_unregistered = unregistered.len() as u64;
        let blobs = Arc::clone(&self.inner.blobs);
        let temp_files = tokio::task::spawn_blocking(move || {
            blobs.delete_files(unregistered);
            blobs.sweep_temp(cutoff)
        })
        .await
        .map_err(blocking_err)??;
        Ok(SweepReport {
            unreferenced,
            unregistered_files: n_unregistered,
            temp_files,
        })
    }

    /* ---------------------------------------------------- maintenance */

    /// WAL checkpoint.
    pub async fn checkpoint(&self, mode: CheckpointMode) -> Result<CheckpointResult> {
        self.with_writer(move |_, conn| checkpoint(conn, mode))
            .await
    }

    /// Rebuild the database file to reclaim space (free pages are wiped).
    /// Blocks writers while it runs.
    pub async fn vacuum(&self) -> Result<()> {
        self.with_writer(|_, conn| {
            conn.execute_batch("VACUUM")?;
            checkpoint(conn, CheckpointMode::Truncate).map(|_| ())
        })
        .await
    }

    /// Verify every page HMAC (`PRAGMA cipher_integrity_check`) and the
    /// b-tree structure (`PRAGMA quick_check`). Returns the problems found.
    pub async fn integrity_check(&self) -> Result<Vec<String>> {
        self.read(|rx| {
            let mut problems = Vec::new();
            rx.conn.pragma_query(None, "cipher_integrity_check", |r| {
                problems.push(r.get::<_, String>(0)?);
                Ok(())
            })?;
            rx.conn.pragma_query(None, "quick_check", |r| {
                let s: String = r.get(0)?;
                if s != "ok" {
                    problems.push(s);
                }
                Ok(())
            })?;
            Ok::<_, StorageError>(problems)
        })
        .await
    }

    /// Rebuild the full-text index in transactions of `batch` messages.
    /// Search results are incomplete until it finishes. Returns the count.
    pub async fn rebuild_search_index(&self, batch: u32) -> Result<u64> {
        self.transaction(|tx| tx.search().clear_index()).await?;
        let mut after = 0i64;
        let mut total = 0u64;
        loop {
            let (last, n) = self
                .transaction(move |tx| tx.search().reindex_batch(after, batch))
                .await?;
            if n == 0 {
                break;
            }
            total += n;
            after = last;
        }
        self.transaction(|tx| tx.search().optimize()).await?;
        Ok(total)
    }

    /// Return the page caches of every connection to the allocator
    /// (`sqlite3_db_release_memory`). Call it when the server goes idle, for
    /// example after a sync round; the caches refill on demand.
    pub async fn release_memory(&self) -> Result<()> {
        self.with_writer(|inner, conn| {
            conn.release_memory()?;
            for r in inner
                .readers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .iter()
            {
                r.release_memory()?;
            }
            Ok::<_, StorageError>(())
        })
        .await
    }

    /// Bytes on disk.
    pub async fn disk_usage(&self) -> Result<DiskUsage> {
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let size = |p: &Path| fs::metadata(p).map_or(0, |m| m.len());
            let with = |suffix: &str| {
                let mut p = inner.db_path.as_os_str().to_owned();
                p.push(suffix);
                PathBuf::from(p)
            };
            let mut usage = DiskUsage {
                database_bytes: size(&inner.db_path),
                wal_bytes: size(&with("-wal")),
                shm_bytes: size(&with("-shm")),
                ..DiskUsage::default()
            };
            for (id, _) in inner.blobs.list_files()? {
                usage.blob_files += 1;
                usage.blob_bytes += size(&inner.blobs.path_of(&id));
            }
            Ok(usage)
        })
        .await
        .map_err(blocking_err)?
    }

    /// Consistent encrypted snapshot into `directory` (new or empty; mode
    /// 0700, files 0600): the database via `VACUUM INTO` with the same key
    /// and cipher (an online, transactional snapshot; never a raw copy of
    /// the live WAL database), then every blob file the snapshot references
    /// (blob files are immutable; deletions are held back until the copy is
    /// done), then `manifest.json` and its HMAC (see [`crate::backup`]).
    /// Opens with the same keys.
    pub async fn backup(&self, directory: impl Into<PathBuf>) -> Result<BackupReport> {
        let dir = directory.into();
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || backup_blocking(&inner, &dir))
            .await
            .map_err(blocking_err)?
    }

    /// Checkpoint and close every connection. Later calls fail with `Closed`.
    pub async fn close(&self) -> Result<()> {
        let permit = Arc::clone(&self.inner.write_gate)
            .acquire_owned()
            .await
            .map_err(|_| StorageError::Closed)?;
        let inner = Arc::clone(&self.inner);
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            inner.closed.store(true, Ordering::Release);
            inner
                .readers
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
            let conn = inner
                .writer
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
            if let Some(conn) = conn {
                let _ = checkpoint(&conn, CheckpointMode::Truncate);
                drop(conn);
            }
            db::tighten_sidecars(&inner.db_path)
        })
        .await
        .map_err(blocking_err)?
    }
}

fn run_transaction<T, E, F>(inner: &Inner, conn: &mut Connection, f: F) -> std::result::Result<T, E>
where
    F: FnOnce(&Tx<'_>) -> std::result::Result<T, E>,
    E: From<StorageError>,
{
    let now = inner.now_ms();
    let txn = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| E::from(e.into()))?;
    let (value, released) = {
        let tx = Tx::new(&txn, now);
        let value = f(&tx)?;
        tx.flush().map_err(E::from)?;
        (value, tx.take_released_blobs())
    };
    txn.commit().map_err(|e| E::from(e.into()))?;
    inner.blobs.delete_files(released);
    Ok(value)
}

fn checkpoint(conn: &Connection, mode: CheckpointMode) -> Result<CheckpointResult> {
    let sql = match mode {
        CheckpointMode::Passive => "PRAGMA wal_checkpoint(PASSIVE)",
        CheckpointMode::Full => "PRAGMA wal_checkpoint(FULL)",
        CheckpointMode::Restart => "PRAGMA wal_checkpoint(RESTART)",
        CheckpointMode::Truncate => "PRAGMA wal_checkpoint(TRUNCATE)",
    };
    Ok(conn.query_row(sql, [], |r| {
        Ok(CheckpointResult {
            busy: r.get::<_, i64>(0)? != 0,
            log_frames: r.get(1)?,
            checkpointed_frames: r.get(2)?,
        })
    })?)
}

fn create_private_file(path: &Path) -> Result<()> {
    let f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.sync_all()?;
    Ok(())
}

fn backup_blocking(inner: &Inner, dir: &Path) -> Result<BackupReport> {
    db::ensure_private_dir(dir)?;
    if fs::read_dir(dir)?.next().is_some() {
        return Err(StorageError::Validation("backup directory must be empty"));
    }
    // Hold blob deletions first: every file the snapshot references must
    // still exist when it is copied.
    let _hold = inner.blobs.hold_deletions();
    let created_at = inner.clock.now();
    let target = dir.join(MAIN_DB_FILE);
    create_private_file(&target)?;
    {
        let snap = db::open_connection(
            &inner.db_path,
            &inner.db_key,
            Role::Reader,
            inner.busy_timeout,
            inner.reader_cache_kib,
        )?;
        // VACUUM INTO writes another file; it is not a change to this
        // database, but query_only forbids it, so lift it on this one-off
        // connection.
        snap.execute_batch("PRAGMA query_only = OFF")?;
        let path = target
            .to_str()
            .ok_or(StorageError::Validation("backup path must be UTF-8"))?;
        snap.execute("VACUUM INTO ?1", [path])?;
    }
    fs::set_permissions(&target, fs::Permissions::from_mode(0o600))?;
    if db::has_plaintext_sqlite_header(&target)? || fs::metadata(&target)?.len() < 4096 {
        return Err(StorageError::EncryptionNotActive(
            "backup snapshot is not encrypted",
        ));
    }
    // Blobs referenced by the snapshot, and its schema version.
    let (ids, schema_version): (BTreeSet<String>, i64) = {
        let check = db::open_connection(
            &target,
            &inner.db_key,
            Role::Reader,
            inner.busy_timeout,
            256,
        )?;
        // The migrations' own record, which `Store::open` checks.
        let version = check.query_row(
            "SELECT coalesce(max(version), 0) FROM schema_version",
            [],
            |r| r.get::<_, i64>(0),
        )?;
        let mut stmt = check.prepare("SELECT id FROM blobs")?;
        let it = stmt.query_map([], |r| r.get::<_, String>(0))?;
        (it.collect::<rusqlite::Result<_>>()?, version)
    };
    db::tighten_sidecars(&target)?;
    fs::File::open(&target)?.sync_all()?;
    let (db_size, db_digest) = backup::hash_file(&target)?;
    let mut entries = vec![backup::manifest_entry(
        MAIN_DB_FILE.to_owned(),
        db_size,
        &db_digest,
    )];
    let mut files = vec![target.clone()];
    let mut bytes = db_size;
    let blob_root = dir.join("blobs");
    db::ensure_private_dir(&blob_root)?;
    let mut blob_count = 0u64;
    for id in ids {
        let id = BlobId::new(id)?;
        let src = inner.blobs.path_of(&id);
        let rel = src
            .strip_prefix(inner.blobs.root())
            .map_err(|_| StorageError::Validation("blob path"))?;
        let dst = blob_root.join(rel);
        if let Some(parent) = dst.parent() {
            db::ensure_private_dir(parent)?;
        }
        let input = match fs::File::open(&src) {
            Ok(f) => f,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(StorageError::NotFound(
                    "blob file referenced by the snapshot",
                ));
            }
            Err(e) => return Err(e.into()),
        };
        let mut out = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&dst)?;
        let (n, digest) = backup::copy_hashing(input, &mut out)?;
        out.sync_all()?;
        bytes += n;
        let rel = backup::slash_path(rel);
        entries.push(backup::manifest_entry(format!("blobs/{rel}"), n, &digest));
        files.push(dst);
        blob_count += 1;
    }
    let manifest = backup::new_manifest(created_at, schema_version, entries);
    backup::write_manifest(dir, &manifest, &inner.db_key)?;
    if let Ok(d) = fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(BackupReport {
        directory: dir.to_path_buf(),
        files,
        bytes,
        blob_count,
        manifest,
    })
}

/* ------------------------------------------------------------------ blobs */

const WRITE_BUFFER: usize = 256 * 1024;

/// Async streaming writer of one sealed blob. Dropping it unfinished
/// removes the temporary file.
pub struct BlobWriter {
    store: Store,
    account: Option<AccountId>,
    kind: BlobKind,
    writer: Option<SyncBlobWriter>,
    pending: Vec<u8>,
}

impl fmt::Debug for BlobWriter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobWriter")
            .field("id", &self.writer.as_ref().map(SyncBlobWriter::id))
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl BlobWriter {
    pub async fn write(&mut self, data: &[u8]) -> Result<()> {
        let mut data = data;
        while !data.is_empty() {
            let room = WRITE_BUFFER - self.pending.len();
            let take = room.min(data.len());
            self.pending.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.pending.len() >= WRITE_BUFFER {
                self.flush().await?;
            }
        }
        Ok(())
    }

    async fn flush(&mut self) -> Result<()> {
        let mut w = self.writer.take().ok_or(StorageError::Closed)?;
        let buf = std::mem::take(&mut self.pending);
        let (w, buf) = tokio::task::spawn_blocking(move || {
            let r = w.write(&buf);
            (w, r.map(|()| buf))
        })
        .await
        .map_err(blocking_err)?;
        let mut buf = buf?;
        buf.clear();
        self.pending = buf;
        self.writer = Some(w);
        Ok(())
    }

    /// Seal, fsync and move into place WITHOUT registering: register it
    /// inside the transaction that references it with
    /// `tx.blobs().register_sealed(&sealed)`, saving one commit per blob.
    /// If that transaction never commits, the file is an orphan that
    /// `sweep_orphan_blobs` removes.
    pub async fn seal(mut self) -> Result<SealedBlob> {
        self.flush().await?;
        let w = self.writer.take().ok_or(StorageError::Closed)?;
        let (id, size, stored) = tokio::task::spawn_blocking(move || w.finish())
            .await
            .map_err(blocking_err)??;
        Ok(SealedBlob {
            id,
            account: self.account.take(),
            kind: self.kind,
            size,
            stored,
        })
    }

    /// Seal, fsync, move into place and register the blob (its own commit).
    pub async fn finish(mut self) -> Result<BlobInfo> {
        self.flush().await?;
        let w = self.writer.take().ok_or(StorageError::Closed)?;
        let (id, size, stored) = tokio::task::spawn_blocking(move || w.finish())
            .await
            .map_err(blocking_err)??;
        let account = self.account.take();
        let kind = self.kind;
        let reg_id = id.clone();
        let registered = self
            .store
            .transaction(move |tx| {
                tx.blobs()
                    .register(&reg_id, account.as_ref(), kind, size, stored)
            })
            .await;
        if registered.is_err() {
            self.store.inner.blobs.delete_files(vec![id]);
        }
        registered
    }

    /// Discard everything written so far.
    pub async fn abort(mut self) {
        let w = self.writer.take();
        let _ = tokio::task::spawn_blocking(move || drop(w)).await;
    }
}

/// A blob file that is durable on disk but not yet registered. See
/// [`BlobWriter::seal`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealedBlob {
    pub(crate) id: BlobId,
    pub(crate) account: Option<AccountId>,
    pub(crate) kind: BlobKind,
    pub(crate) size: u64,
    pub(crate) stored: u64,
}

impl SealedBlob {
    pub fn id(&self) -> &BlobId {
        &self.id
    }

    pub fn size_bytes(&self) -> u64 {
        self.size
    }
}

/// Async reader of one sealed blob.
pub struct BlobReader {
    reader: Option<SyncBlobReader>,
}

impl fmt::Debug for BlobReader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobReader").finish_non_exhaustive()
    }
}

impl BlobReader {
    /// The next authenticated plaintext chunk (at most 64 KiB), or `None` at
    /// the verified end. Any tampering, truncation or reordering is
    /// `BlobIntegrity`; no unauthenticated byte is ever returned.
    pub async fn next_chunk(&mut self) -> Result<Option<Vec<u8>>> {
        let Some(mut r) = self.reader.take() else {
            return Ok(None);
        };
        let (r, out) = tokio::task::spawn_blocking(move || {
            let out = r.next_segment();
            (r, out)
        })
        .await
        .map_err(blocking_err)?;
        let out = out?;
        if out.is_some() {
            self.reader = Some(r);
        }
        Ok(out)
    }
}
