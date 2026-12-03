//! Backup manifests, verified restore copies and the archive container.
//!
//! # Backup directory (format version 1)
//!
//! ```text
//! <backup>/              0700
//!   mail.db              0600  VACUUM INTO snapshot, SQLCipher, same key as the store
//!   blobs/<xx>/<id>.otb  0600  sealed blob files the snapshot references (unchanged)
//!   manifest.json        0600  what the backup holds (below)
//!   manifest.hmac        0600  HMAC-SHA-512 of manifest.json, lowercase hex and "\n"
//! ```
//!
//! `manifest.json` lists every data file with its size and SHA-512, the
//! schema version of the snapshot, when it was taken and by which build.
//! Its MAC key is derived from the database key, so only a holder of the
//! installation's keys can produce or check it, and it proves the file
//! list (a removed, added, swapped, truncated or modified file) on top of
//! SQLCipher's page HMACs and the blob AEAD:
//!
//! ```text
//! mac key = HKDF-SHA-512(salt = "offtray-backup-manifest-v1", IKM = database key,
//!                        info = "manifest hmac-sha512", L = 64)
//! mac     = HMAC-SHA-512(mac key, manifest.json bytes)
//! ```
//!
//! # Archive container (format version 1)
//!
//! The plaintext inside an encrypted backup archive (see
//! `offtray_security::crypto::recipient_stream`) is the backup directory
//! as a flat sequence of records:
//!
//! ```text
//! archive = "OTBA" || 0x01 || 0x00 0x00 0x00 || entry* || end
//! entry   = 0x01 || BE16 path length || path (UTF-8) || BE64 size || size bytes
//! end     = 0x00 || BE64 number of entries
//! ```
//!
//! Paths are the relative paths above (`/`-separated). `manifest.json`
//! and `manifest.hmac` come first, in that order; the MAC is checked as
//! soon as both are read, before any data is written. After them come
//! exactly the files the authenticated manifest lists, in its order, each
//! with its listed size; every file's SHA-512 is checked as it is written.
//! Anything else (an unlisted, reordered, missing, larger or smaller entry,
//! or data after `end`) is refused. Anyone holding the recipient public key
//! can build a well-formed archive, so nothing in it is trusted before the
//! manifest MAC verifies. Restoring unpacks into a new private directory
//! and then checks it like a backup directory.
//!
//! # Reading backup directories
//!
//! Files of a backup directory are opened without following a final
//! symbolic link (`O_NOFOLLOW`) and without blocking (`O_NONBLOCK`, so a
//! FIFO cannot stall a restore), must be regular files, and are read only
//! up to their listed size plus one byte: an oversize file is refused
//! without being copied.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use aws_lc_rs::digest::{Context, SHA512};
use aws_lc_rs::hkdf::{HKDF_SHA512, KeyType, Salt};
use aws_lc_rs::hmac;
use offtray_contracts::Instant;
use serde::{Deserialize, Serialize};

use crate::blobs::BlobId;
use crate::db::{self, MAIN_DB_FILE, Role};
use crate::error::StorageError;
use crate::keys::Key256;

/// The manifest file of a backup directory.
/// The schema version of a database: the migrations' own record, which
/// `Store::open` checks (`user_version` only mirrors it).
pub(crate) const SCHEMA_SQL: &str = "SELECT coalesce(max(version), 0) FROM schema_version";
pub const MANIFEST_FILE: &str = "manifest.json";
/// Its MAC.
pub const MANIFEST_MAC_FILE: &str = "manifest.hmac";
const FORMAT: &str = "offtray-backup";
const FORMAT_VERSION: u32 = 1;
/// About 280 bytes per listed file: room for some 60 000 blob files.
const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
const MAX_MAC_BYTES: u64 = 1024;
const MAC_SALT: &[u8] = b"offtray-backup-manifest-v1";
const MAC_INFO: &[u8] = b"manifest hmac-sha512";
const ARCHIVE_MAGIC: &[u8; 4] = b"OTBA";
const ARCHIVE_VERSION: u8 = 1;
const MAX_PATH: usize = 255;
const COPY_BUFFER: usize = 256 * 1024;

/// What can go wrong reading, checking or restoring a backup. Messages
/// name files of the backup by their relative path (the database or an
/// opaque blob id), never mail content.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BackupError {
    #[error("this is not an Offtray backup ({0} is missing)")]
    NotABackup(&'static str),
    /// The MAC does not verify: other keys, or the manifest was modified.
    #[error(
        "the backup manifest does not verify with these keys (the backup was made with other keys, or it was modified)"
    )]
    ManifestRejected,
    #[error("the backup manifest is invalid: {0}")]
    ManifestInvalid(&'static str),
    #[error("the backup format version {0} is not supported by this build")]
    UnsupportedVersion(u32),
    #[error("a file of the backup is missing: {0}")]
    Missing(String),
    #[error("a file of the backup was modified or truncated: {0}")]
    Mismatch(String),
    #[error("the backup contains a file it does not list: {0}")]
    Unlisted(String),
    /// A symbolic link, FIFO, device or other non-regular file where the
    /// backup lists a file.
    #[error("a file of the backup is not a regular file: {0}")]
    NotRegular(String),
    #[error("the backup database is not encrypted")]
    PlaintextDatabase,
    #[error("the backup archive is malformed: {0}")]
    Archive(&'static str),
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}

/// One data file of a backup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ManifestFile {
    /// Relative, `/`-separated.
    pub path: String,
    pub size: u64,
    /// Lowercase hex.
    pub sha512: String,
}

/// `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BackupManifest {
    /// `"offtray-backup"`.
    pub format: String,
    pub version: u32,
    pub created_at: Instant,
    /// The build that wrote it, e.g. `offtray-storage 0.1.0`.
    pub producer: String,
    /// `PRAGMA user_version` of the snapshot.
    pub schema_version: i64,
    pub files: Vec<ManifestFile>,
}

impl BackupManifest {
    /// Total bytes of the data files.
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }

    /// Number of blob files.
    pub fn blob_count(&self) -> usize {
        self.files.iter().filter(|f| f.path != MAIN_DB_FILE).count()
    }
}

/// Row counts and schema of a snapshot, for a restore preview.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SnapshotInfo {
    pub schema_version: i64,
    pub accounts: i64,
    pub messages: i64,
    pub drafts: i64,
    pub blobs: i64,
    /// Plaintext bytes of the registered blobs.
    pub blob_bytes: i64,
}

/// What a verified copy or unpack wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CopyReport {
    pub files: u64,
    pub bytes: u64,
    /// Files in the source that the manifest does not list (ignored).
    pub ignored: u64,
}

struct MacKey;
impl KeyType for MacKey {
    fn len(&self) -> usize {
        64
    }
}

fn mac_key(db_key: &Key256) -> Result<hmac::Key, StorageError> {
    let prk = Salt::new(HKDF_SHA512, MAC_SALT).extract(db_key.expose());
    let okm = prk.expand(&[MAC_INFO], MacKey)?;
    let mut raw = zeroize::Zeroizing::new([0u8; 64]);
    okm.fill(raw.as_mut())?;
    Ok(hmac::Key::new(hmac::HMAC_SHA512, raw.as_ref()))
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// True for the relative paths a backup may hold: `mail.db` and
/// `blobs/<last two characters of the id>/<blob id>.otb`.
pub fn is_backup_data_path(path: &str) -> bool {
    if path == MAIN_DB_FILE {
        return true;
    }
    let mut parts = path.split('/');
    let (Some("blobs"), Some(shard), Some(file), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    let Some(id) = file.strip_suffix(".otb") else {
        return false;
    };
    BlobId::new(id).is_ok() && id.len() == 26 && &id[24..] == shard
}

/// A relative path as `/`-separated text.
pub(crate) fn slash_path(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

fn rel_to_path(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |p, part| p.join(part))
}

/// Copies `input` to `output`, returning the byte count and SHA-512.
pub(crate) fn copy_hashing(
    mut input: impl Read,
    mut output: impl Write,
) -> io::Result<(u64, [u8; 64])> {
    let mut ctx = Context::new(&SHA512);
    let mut buf = vec![0u8; COPY_BUFFER];
    let mut n = 0u64;
    loop {
        let k = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(k) => k,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        ctx.update(&buf[..k]);
        output.write_all(&buf[..k])?;
        n += k as u64;
    }
    let mut d = [0u8; 64];
    d.copy_from_slice(ctx.finish().as_ref());
    Ok((n, d))
}

/// SHA-512 and size of a file.
pub(crate) fn hash_file(path: &Path) -> io::Result<(u64, [u8; 64])> {
    copy_hashing(File::open(path)?, io::sink())
}

fn new_private_file(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

fn ensure_parent(root: &Path, path: &Path) -> Result<(), StorageError> {
    if let Some(parent) = path.parent()
        && parent != root
    {
        if let Some(grand) = parent.parent()
            && grand != root
        {
            db::ensure_private_dir(grand)?;
        }
        db::ensure_private_dir(parent)?;
    }
    Ok(())
}

/// Writes `manifest.json` and `manifest.hmac` into `dir` (new files, 0600).
pub(crate) fn write_manifest(
    dir: &Path,
    manifest: &BackupManifest,
    db_key: &Key256,
) -> Result<(), StorageError> {
    let bytes = serde_json::to_vec_pretty(manifest)
        .map_err(|_| StorageError::Validation("backup manifest"))?;
    let tag = hmac::sign(&mac_key(db_key)?, &bytes);
    for (name, content) in [
        (MANIFEST_FILE, bytes),
        (
            MANIFEST_MAC_FILE,
            format!("{}\n", hex(tag.as_ref())).into_bytes(),
        ),
    ] {
        let mut f = new_private_file(&dir.join(name))?;
        f.write_all(&content)?;
        f.sync_all()?;
    }
    Ok(())
}

/// The manifest of a new backup.
pub(crate) fn new_manifest(
    created_at: Instant,
    schema_version: i64,
    files: Vec<ManifestFile>,
) -> BackupManifest {
    BackupManifest {
        format: FORMAT.to_owned(),
        version: FORMAT_VERSION,
        created_at,
        producer: format!("offtray-storage {}", env!("CARGO_PKG_VERSION")),
        schema_version,
        files,
    }
}

pub(crate) fn manifest_entry(rel: String, size: u64, digest: &[u8; 64]) -> ManifestFile {
    ManifestFile {
        path: rel,
        size,
        sha512: hex(digest),
    }
}

/// Why [`open_regular`] refused a path.
enum OpenError {
    NotFound,
    NotRegular,
    Io(io::Error),
}

/// `O_NOFOLLOW | O_NONBLOCK` for [`OpenOptionsExt::custom_flags`].
fn no_follow_flags() -> i32 {
    let bits = (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits();
    i32::try_from(bits).unwrap_or(0)
}

/// Opens `path` for reading if it is a regular file: a final symbolic
/// link is not followed, a FIFO does not block, and a directory, FIFO,
/// socket or device is refused. The parent directories inside `root` must
/// be real directories, not links.
fn open_regular(root: &Path, rel: &str) -> Result<File, OpenError> {
    let mut dir = root.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    if let Some((_, parents)) = parts.split_last() {
        for part in parents {
            dir.push(part);
            match fs::symlink_metadata(&dir) {
                Ok(m) if m.file_type().is_dir() => {}
                Ok(_) => return Err(OpenError::NotRegular),
                Err(e) if e.kind() == ErrorKind::NotFound => return Err(OpenError::NotFound),
                Err(e) => return Err(OpenError::Io(e)),
            }
        }
    }
    let path = rel_to_path(root, rel);
    let file = match fs::OpenOptions::new()
        .read(true)
        .custom_flags(no_follow_flags())
        .open(&path)
    {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(OpenError::NotFound),
        Err(e) => {
            // ELOOP from O_NOFOLLOW, or another refusal: a link is never
            // read through.
            return match fs::symlink_metadata(&path) {
                Ok(m) if !m.file_type().is_file() => Err(OpenError::NotRegular),
                _ => Err(OpenError::Io(e)),
            };
        }
    };
    match file.metadata() {
        Ok(m) if m.file_type().is_file() => Ok(file),
        Ok(_) => Err(OpenError::NotRegular),
        Err(e) => Err(OpenError::Io(e)),
    }
}

/// [`open_regular`] for a file the manifest lists.
fn open_listed(root: &Path, rel: &str) -> Result<File, BackupError> {
    open_regular(root, rel).map_err(|e| match e {
        OpenError::NotFound => BackupError::Missing(rel.to_owned()),
        OpenError::NotRegular => BackupError::NotRegular(rel.to_owned()),
        OpenError::Io(e) => BackupError::Io(e),
    })
}

/// Reads at most `max` bytes from `input`; more is an error.
fn read_capped(input: impl Read, max: u64) -> Result<Vec<u8>, BackupError> {
    let mut buf = Vec::new();
    input.take(max + 1).read_to_end(&mut buf)?;
    if buf.len() as u64 > max {
        return Err(BackupError::ManifestInvalid("too large"));
    }
    Ok(buf)
}

fn read_bounded(dir: &Path, name: &'static str, max: u64) -> Result<Vec<u8>, BackupError> {
    let f = open_regular(dir, name).map_err(|e| match e {
        OpenError::NotFound => BackupError::NotABackup(name),
        OpenError::NotRegular => BackupError::NotRegular(name.to_owned()),
        OpenError::Io(e) => BackupError::Io(e),
    })?;
    read_capped(f, max)
}

/// Reads the manifest of the backup in `dir` and checks its MAC with
/// `db_key`, its format and its file list (paths, no duplicates, exactly
/// one database). The data files themselves are checked by
/// [`copy_verified`] or [`verify_in_place`].
pub fn read_manifest(dir: &Path, db_key: &Key256) -> Result<BackupManifest, BackupError> {
    let bytes = read_bounded(dir, MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
    let mac_text = read_bounded(dir, MANIFEST_MAC_FILE, MAX_MAC_BYTES)?;
    verify_manifest(&bytes, &mac_text, db_key)
}

/// Checks the MAC of `manifest.json` bytes, then parses and checks them.
fn verify_manifest(
    bytes: &[u8],
    mac_text: &[u8],
    db_key: &Key256,
) -> Result<BackupManifest, BackupError> {
    let mac_text = std::str::from_utf8(mac_text)
        .map_err(|_| BackupError::ManifestInvalid("manifest.hmac is not text"))?;
    let tag = unhex(mac_text.trim_end_matches('\n'))
        .filter(|t| t.len() == 64)
        .ok_or(BackupError::ManifestInvalid("manifest.hmac is malformed"))?;
    hmac::verify(&mac_key(db_key)?, bytes, &tag).map_err(|_| BackupError::ManifestRejected)?;
    let manifest: BackupManifest = serde_json::from_slice(bytes)
        .map_err(|_| BackupError::ManifestInvalid("manifest.json does not parse"))?;
    if manifest.format != FORMAT {
        return Err(BackupError::ManifestInvalid("unknown format"));
    }
    if manifest.version != FORMAT_VERSION {
        return Err(BackupError::UnsupportedVersion(manifest.version));
    }
    let mut seen = BTreeSet::new();
    for f in &manifest.files {
        if !is_backup_data_path(&f.path) {
            return Err(BackupError::ManifestInvalid("a listed path is not allowed"));
        }
        if !seen.insert(f.path.as_str()) {
            return Err(BackupError::ManifestInvalid("a path is listed twice"));
        }
        if unhex(&f.sha512).is_none_or(|d| d.len() != 64) {
            return Err(BackupError::ManifestInvalid("a digest is malformed"));
        }
    }
    if !seen.contains(MAIN_DB_FILE) {
        return Err(BackupError::ManifestInvalid("no database listed"));
    }
    Ok(manifest)
}

fn check(entry: &ManifestFile, size: u64, digest: &[u8; 64]) -> Result<(), BackupError> {
    if size != entry.size || hex(digest) != entry.sha512 {
        return Err(BackupError::Mismatch(entry.path.clone()));
    }
    Ok(())
}

/// Every regular file under `dir`, as relative `/`-separated paths.
fn list_files(dir: &Path) -> io::Result<Vec<String>> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<()> {
        for e in fs::read_dir(dir)? {
            let e = e?;
            let t = e.file_type()?;
            if t.is_dir() {
                walk(root, &e.path(), out)?;
            } else {
                let path = e.path();
                out.push(
                    path.strip_prefix(root)
                        .map_or_else(|_| String::new(), slash_path),
                );
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

/// Copies the files `manifest` lists from the backup directory `from` into
/// the new private directory `to` (it must be empty), checking every size
/// and SHA-512 on the bytes actually written. Files 0600, directories 0700.
/// Unlisted files in `from` are counted and ignored. On error, `to` may
/// hold a partial copy: the caller removes it.
pub fn copy_verified(
    from: &Path,
    to: &Path,
    manifest: &BackupManifest,
) -> Result<CopyReport, BackupError> {
    db::ensure_private_dir(to)?;
    if fs::read_dir(to)?.next().is_some() {
        return Err(StorageError::Validation("restore staging directory must be empty").into());
    }
    let listed: BTreeSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    let ignored = list_files(from)?
        .into_iter()
        .filter(|p| !listed.contains(p.as_str()) && p != MANIFEST_FILE && p != MANIFEST_MAC_FILE)
        .count() as u64;
    let mut report = CopyReport {
        ignored,
        ..CopyReport::default()
    };
    for entry in &manifest.files {
        let input = open_listed(from, &entry.path)?;
        let dst = rel_to_path(to, &entry.path);
        ensure_parent(to, &dst)?;
        let mut out = new_private_file(&dst)?;
        // One byte more than listed: an oversize file fails the size check
        // without being copied whole.
        let (n, digest) = copy_hashing(input.take(entry.size.saturating_add(1)), &mut out)?;
        out.sync_all()?;
        check(entry, n, &digest)?;
        report.files += 1;
        report.bytes += n;
    }
    if db::has_plaintext_sqlite_header(&to.join(MAIN_DB_FILE))? {
        return Err(BackupError::PlaintextDatabase);
    }
    Ok(report)
}

/// Checks the files of the backup in `dir` against `manifest` without
/// changing anything: every listed file present with the listed size and
/// SHA-512, and the database encrypted. Unlisted files are an error when
/// `strict`, otherwise counted in [`CopyReport::ignored`].
pub fn check_in_place(
    dir: &Path,
    manifest: &BackupManifest,
    strict: bool,
) -> Result<CopyReport, BackupError> {
    let listed: BTreeSet<&str> = manifest.files.iter().map(|f| f.path.as_str()).collect();
    let mut report = CopyReport::default();
    for rel in list_files(dir)? {
        if !listed.contains(rel.as_str()) && rel != MANIFEST_FILE && rel != MANIFEST_MAC_FILE {
            if strict {
                return Err(BackupError::Unlisted(rel));
            }
            report.ignored += 1;
        }
    }
    for entry in &manifest.files {
        let input = open_listed(dir, &entry.path)?;
        let (n, digest) = copy_hashing(input.take(entry.size.saturating_add(1)), io::sink())?;
        check(entry, n, &digest)?;
        report.files += 1;
        report.bytes += n;
    }
    if db::has_plaintext_sqlite_header(&dir.join(MAIN_DB_FILE))? {
        return Err(BackupError::PlaintextDatabase);
    }
    Ok(report)
}

/// Checks a backup laid out in `dir` (an unpacked archive) like
/// [`check_in_place`] with nothing unlisted allowed, then removes the two
/// manifest files so `dir` is a data directory.
pub fn verify_in_place(dir: &Path, manifest: &BackupManifest) -> Result<CopyReport, BackupError> {
    let report = check_in_place(dir, manifest, true)?;
    fs::remove_file(dir.join(MANIFEST_FILE))?;
    fs::remove_file(dir.join(MANIFEST_MAC_FILE))?;
    Ok(report)
}

/// Schema version and row counts of the database at `db_path` (a private
/// copy: opening it may create `-wal`/`-shm` files next to it).
pub fn snapshot_info(db_path: &Path, db_key: &Key256) -> Result<SnapshotInfo, BackupError> {
    let conn = db::open_connection(
        db_path,
        db_key,
        Role::Reader,
        std::time::Duration::from_secs(5),
        256,
    )?;
    let one = |sql: &str| -> Result<i64, StorageError> {
        Ok(conn.query_row(sql, [], |r| r.get::<_, i64>(0))?)
    };
    let info = SnapshotInfo {
        schema_version: one(SCHEMA_SQL)?,
        accounts: one("SELECT count(*) FROM accounts")?,
        messages: one("SELECT count(*) FROM messages")?,
        drafts: one("SELECT count(*) FROM drafts")?,
        blobs: one("SELECT count(*) FROM blobs")?,
        blob_bytes: one("SELECT coalesce(sum(size_bytes), 0) FROM blobs")?,
    };
    drop(conn);
    db::tighten_sidecars(db_path)?;
    Ok(info)
}

/* ------------------------------------------------------------ archive */

fn archive_err(what: &'static str) -> BackupError {
    BackupError::Archive(what)
}

/// Writes the backup directory `dir` (manifest first) as an archive
/// stream into `out`. Returns the number of entries.
pub fn pack(
    dir: &Path,
    manifest: &BackupManifest,
    out: &mut impl Write,
) -> Result<u64, BackupError> {
    out.write_all(ARCHIVE_MAGIC)?;
    out.write_all(&[ARCHIVE_VERSION, 0, 0, 0])?;
    let mut names: Vec<&str> = vec![MANIFEST_FILE, MANIFEST_MAC_FILE];
    names.extend(manifest.files.iter().map(|f| f.path.as_str()));
    let mut count = 0u64;
    for rel in names {
        let path = rel_to_path(dir, rel);
        let f = match File::open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(BackupError::Missing(rel.to_owned()));
            }
            Err(e) => return Err(e.into()),
        };
        let size = f.metadata()?.len();
        let len = u16::try_from(rel.len()).map_err(|_| archive_err("path too long"))?;
        out.write_all(&[1])?;
        out.write_all(&len.to_be_bytes())?;
        out.write_all(rel.as_bytes())?;
        out.write_all(&size.to_be_bytes())?;
        let (n, _) = copy_hashing(f.take(size), &mut *out)?;
        if n != size {
            return Err(BackupError::Mismatch(rel.to_owned()));
        }
        count += 1;
    }
    out.write_all(&[0])?;
    out.write_all(&count.to_be_bytes())?;
    Ok(count)
}

fn read_exact_or(
    input: &mut impl Read,
    buf: &mut [u8],
    what: &'static str,
) -> Result<(), BackupError> {
    input.read_exact(buf).map_err(|e| {
        if e.kind() == ErrorKind::UnexpectedEof {
            archive_err(what)
        } else {
            BackupError::Io(e)
        }
    })
}

/// One entry header of the archive: `None` at `end` (after checking its
/// entry count against `entries`).
fn next_entry(input: &mut impl Read, entries: u64) -> Result<Option<(String, u64)>, BackupError> {
    let mut kind = [0u8; 1];
    read_exact_or(input, &mut kind, "truncated")?;
    match kind[0] {
        0 => {
            let mut n = [0u8; 8];
            read_exact_or(input, &mut n, "truncated")?;
            if u64::from_be_bytes(n) != entries {
                return Err(archive_err("entry count does not match"));
            }
            return Ok(None);
        }
        1 => {}
        _ => return Err(archive_err("unknown record")),
    }
    let mut len = [0u8; 2];
    read_exact_or(input, &mut len, "truncated")?;
    let len = usize::from(u16::from_be_bytes(len));
    if len == 0 || len > MAX_PATH {
        return Err(archive_err("bad path length"));
    }
    let mut raw = vec![0u8; len];
    read_exact_or(input, &mut raw, "truncated")?;
    let rel = String::from_utf8(raw).map_err(|_| archive_err("path is not UTF-8"))?;
    let mut size = [0u8; 8];
    read_exact_or(input, &mut size, "truncated")?;
    Ok(Some((rel, u64::from_be_bytes(size))))
}

/// Reads the next entry, which must be `name` of at most `max` bytes,
/// into memory.
fn read_manifest_entry(
    input: &mut impl Read,
    entries: u64,
    name: &'static str,
    max: u64,
) -> Result<Vec<u8>, BackupError> {
    let Some((rel, size)) = next_entry(input, entries)? else {
        return Err(archive_err("the manifest is missing"));
    };
    if rel != name {
        return Err(archive_err("the manifest must come first"));
    }
    if size > max {
        return Err(archive_err("manifest too large"));
    }
    let bytes = read_capped((&mut *input).take(size), size)?;
    if bytes.len() as u64 != size {
        return Err(archive_err("truncated"));
    }
    Ok(bytes)
}

/// An entry the manifest does not list. Its path is named only when it is
/// one a backup may hold: the archive is not trusted, so its other text is
/// never shown.
fn unlisted(rel: String) -> BackupError {
    if is_backup_data_path(&rel) || rel == MANIFEST_FILE || rel == MANIFEST_MAC_FILE {
        BackupError::Unlisted(rel)
    } else {
        archive_err("path not allowed")
    }
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut f = new_private_file(path)?;
    f.write_all(bytes)?;
    f.sync_all()
}

/// Unpacks an archive stream into the new private directory `dir` (it must
/// be empty) and returns its authenticated manifest.
///
/// `manifest.json` and `manifest.hmac` must come first and are checked
/// with `db_key` before anything else is written; then exactly the files
/// the manifest lists, in its order, each with its listed size and
/// SHA-512. Then reads `input` to its end, so an authenticated stream
/// verifies its final segment. The manifest files are written too: check
/// the result with [`verify_in_place`]. On error, `dir` may hold a partial
/// copy: the caller removes it.
pub fn unpack(
    input: &mut impl Read,
    dir: &Path,
    db_key: &Key256,
) -> Result<(BackupManifest, CopyReport), BackupError> {
    db::ensure_private_dir(dir)?;
    if fs::read_dir(dir)?.next().is_some() {
        return Err(StorageError::Validation("restore staging directory must be empty").into());
    }
    let mut head = [0u8; 8];
    read_exact_or(input, &mut head, "too short")?;
    if &head[..4] != ARCHIVE_MAGIC {
        return Err(archive_err("not an Offtray backup archive"));
    }
    if head[4] != ARCHIVE_VERSION || head[5..] != [0, 0, 0] {
        return Err(archive_err("unsupported archive version"));
    }
    let bytes = read_manifest_entry(input, 0, MANIFEST_FILE, MAX_MANIFEST_BYTES)?;
    let mac_text = read_manifest_entry(input, 1, MANIFEST_MAC_FILE, MAX_MAC_BYTES)?;
    let manifest = verify_manifest(&bytes, &mac_text, db_key)?;
    write_private(&dir.join(MANIFEST_FILE), &bytes)?;
    write_private(&dir.join(MANIFEST_MAC_FILE), &mac_text)?;

    let mut report = CopyReport::default();
    let mut entries = 2u64;
    for entry in &manifest.files {
        let Some((rel, size)) = next_entry(input, entries)? else {
            return Err(BackupError::Missing(entry.path.clone()));
        };
        if rel != entry.path {
            return Err(if manifest.files.iter().any(|f| f.path == rel) {
                archive_err("entries are not in the manifest's order")
            } else {
                unlisted(rel)
            });
        }
        if size != entry.size {
            return Err(BackupError::Mismatch(rel));
        }
        let dst = rel_to_path(dir, &rel);
        ensure_parent(dir, &dst)?;
        let mut out = new_private_file(&dst)?;
        let (n, digest) = copy_hashing((&mut *input).take(size), &mut out)?;
        if n != size {
            return Err(archive_err("truncated"));
        }
        check(entry, n, &digest)?;
        out.sync_all()?;
        entries += 1;
        report.files += 1;
        report.bytes += n;
    }
    if let Some((rel, _)) = next_entry(input, entries)? {
        return Err(unlisted(rel));
    }
    let mut probe = [0u8; 1];
    loop {
        match input.read(&mut probe) {
            Ok(0) => break,
            Ok(_) => return Err(archive_err("data after the end")),
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok((manifest, report))
}

/// Sets 0700 on `dir` and 0600 on every file below it (after a restore).
pub fn tighten_tree(dir: &Path) -> io::Result<()> {
    fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    for e in fs::read_dir(dir)? {
        let e = e?;
        let t = e.file_type()?;
        if t.is_dir() {
            tighten_tree(&e.path())?;
        } else if t.is_file() {
            fs::set_permissions(e.path(), fs::Permissions::from_mode(0o600))?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn data_paths_are_strict() {
        assert!(is_backup_data_path("mail.db"));
        assert!(is_backup_data_path(
            "blobs/AB/01ARZ3NDEKTSV4RRFFQ69G5FAB.otb"
        ));
        for bad in [
            "blobs/XX/01ARZ3NDEKTSV4RRFFQ69G5FAB.otb",
            "blobs/AB/01ARZ3NDEKTSV4RRFFQ69G5FAB.tmp",
            "blobs/AB/../mail.db",
            "/etc/passwd",
            "../mail.db",
            "mail.db-wal",
            "blobs/tmp/01ARZ3NDEKTSV4RRFFQ69G5FAB.otb",
            "blobs/AB/x/01ARZ3NDEKTSV4RRFFQ69G5FAB.otb",
            "manifest.json",
            "",
        ] {
            assert!(!is_backup_data_path(bad), "{bad}");
        }
    }

    #[test]
    fn hex_round_trips() {
        assert_eq!(
            unhex(&hex(&[0, 1, 0xab, 0xff])).unwrap(),
            vec![0, 1, 0xab, 0xff]
        );
        assert!(unhex("abc").is_none());
        assert!(unhex("zz").is_none());
    }
}
