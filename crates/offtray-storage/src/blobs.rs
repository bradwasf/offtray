//! Sealed blob files: raw RFC 5322 messages and attachments.
//!
//! # Construction
//!
//! The online-AE construction of Tink's "AES-GCM-HKDF streaming AEAD"
//! (Hoang and Shen, "Security of Streaming Encryption in Google's Tink
//! Library", 2020), itself an instance of the STREAM construction of Hoang,
//! Reyhanitabar, Rogaway and Vizár ("Online Authenticated-Encryption and its
//! Nonce-Reuse Misuse-Resistance", CRYPTO 2015), with HKDF-SHA-512 for the
//! per-blob key and the header plus blob id as GCM associated data:
//!
//! - `blob_key = HKDF-SHA-512(salt = header.salt, ikm = store blob key,
//!   info = "offtray-blob-v1" || 0x00 || blob_id)` (32 bytes, AES-256-GCM).
//!   A fresh random 256-bit salt per blob gives every blob its own key, so
//!   nonces can never repeat across blobs under one key.
//! - Segment `i` (0-based) of a blob: `nonce = nonce_prefix(7) || BE32(i) ||
//!   last(1)`, `aad = header(48) || blob_id`, ciphertext = AES-256-GCM(plaintext)
//!   || 16-byte tag. Every segment except the last holds exactly 64 KiB of
//!   plaintext; the last holds 0..64 KiB - 1 bytes (an empty final segment is
//!   appended when the length is a multiple of 64 KiB) and is sealed with
//!   `last = 1`.
//!
//! Detected on read: any modified byte (GCM tag), reordered segments (index
//! in the nonce), segments moved between blobs (per-blob key and blob id in
//! the AAD), truncation at or inside a segment (the final segment must carry
//! `last = 1` and be followed by end of file), appended data, and a
//! modified header (it is AAD of every segment and its salt feeds the key).
//!
//! # File format (version 1)
//!
//! ```text
//! offset  size  field
//! 0       4     magic "OTBL"
//! 4       1     format version = 1
//! 5       1     log2(segment size) = 16
//! 6       2     reserved, zero
//! 8       32    HKDF salt (random)
//! 40      7     nonce prefix (random)
//! 47      1     reserved, zero
//! 48      ...   segments, each ciphertext || tag(16)
//! ```
//!
//! Files live at `blobs/<shard>/<id>.otb` (shard = last two characters of the
//! id), mode 0600, in directories of mode 0700. They are written to
//! `blobs/tmp/`, fsynced (F_FULLFSYNC on Apple platforms), renamed into place,
//! and the directory is fsynced before the database row that registers the
//! blob is committed. Files are immutable once in place: a replaced blob
//! gets a new id.

use std::fmt;
use std::fs::{self, File, OpenOptions as FsOpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use aws_lc_rs::aead::{AES_256_GCM, Aad, LessSafeKey, NONCE_LEN, Nonce, UnboundKey};
use aws_lc_rs::hkdf::{HKDF_SHA512, Salt};
use offtray_contracts::ids::AccountId;
use serde::{Deserialize, Serialize};

use crate::error::{Result, StorageError};
use crate::keys::Key256;
use crate::util;

/// Plaintext bytes per segment.
pub const SEGMENT_BYTES: usize = 1 << SEGMENT_LOG2;
const SEGMENT_LOG2: u8 = 16;
const TAG_LEN: usize = 16;
const HEADER_LEN: usize = 48;
const MAGIC: &[u8; 4] = b"OTBL";
const FORMAT_VERSION: u8 = 1;
const INFO_PREFIX: &[u8] = b"offtray-blob-v1\0";
const FILE_EXT: &str = "otb";

/// What a blob holds (accounting and orphan sweep).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BlobKind {
    RawMessage,
    Attachment,
    DraftAttachment,
    OutboundMessage,
    Other,
}

/// Blob identifier: a ULID (26 characters of Crockford base32). Validated
/// so it is always safe as a file name.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct BlobId(String);

impl BlobId {
    pub fn new(value: impl Into<String>) -> Result<Self> {
        let value = value.into();
        let ok = value.len() == 26
            && value.bytes().all(|b| {
                b.is_ascii_digit()
                    || (b.is_ascii_uppercase() && !matches!(b, b'I' | b'L' | b'O' | b'U'))
            });
        if ok {
            Ok(Self(value))
        } else {
            Err(StorageError::Validation("malformed blob id"))
        }
    }

    pub(crate) fn generate() -> Result<Self> {
        Self::new(util::new_id()?)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn shard(&self) -> &str {
        &self.0[24..]
    }
}

impl TryFrom<String> for BlobId {
    type Error = StorageError;
    fn try_from(value: String) -> Result<Self> {
        Self::new(value)
    }
}

impl From<BlobId> for String {
    fn from(value: BlobId) -> Self {
        value.0
    }
}

impl fmt::Debug for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BlobId({})", self.0)
    }
}

impl fmt::Display for BlobId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Registered blob metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobInfo {
    pub id: BlobId,
    pub account_id: Option<AccountId>,
    pub kind: BlobKind,
    /// Plaintext length.
    pub size_bytes: u64,
    /// Bytes on disk (header, ciphertext and tags).
    pub stored_bytes: u64,
    pub created_at: offtray_contracts::Instant,
}

/* ------------------------------------------------------------ the cipher */

struct SegmentCipher {
    key: LessSafeKey,
    nonce_prefix: [u8; 7],
    aad: Vec<u8>,
}

impl SegmentCipher {
    fn new(master: &Key256, header: &[u8; HEADER_LEN], id: &BlobId) -> Result<Self> {
        let mut salt = [0u8; 32];
        salt.copy_from_slice(&header[8..40]);
        let mut nonce_prefix = [0u8; 7];
        nonce_prefix.copy_from_slice(&header[40..47]);
        let prk = Salt::new(HKDF_SHA512, &salt).extract(master.expose());
        let info: [&[u8]; 2] = [INFO_PREFIX, id.as_str().as_bytes()];
        let okm = prk.expand(&info, &AES_256_GCM)?;
        let key = LessSafeKey::new(UnboundKey::from(okm));
        let mut aad = Vec::with_capacity(HEADER_LEN + 26);
        aad.extend_from_slice(header);
        aad.extend_from_slice(id.as_str().as_bytes());
        Ok(Self {
            key,
            nonce_prefix,
            aad,
        })
    }

    fn nonce(&self, index: u32, last: bool) -> Nonce {
        let mut n = [0u8; NONCE_LEN];
        n[..7].copy_from_slice(&self.nonce_prefix);
        n[7..11].copy_from_slice(&index.to_be_bytes());
        n[11] = u8::from(last);
        Nonce::assume_unique_for_key(n)
    }

    /// Seal `buf` in place and append the tag.
    fn seal(&self, index: u32, last: bool, buf: &mut Vec<u8>) -> Result<()> {
        let tag = self.key.seal_in_place_separate_tag(
            self.nonce(index, last),
            Aad::from(self.aad.as_slice()),
            buf.as_mut_slice(),
        )?;
        buf.extend_from_slice(tag.as_ref());
        Ok(())
    }

    /// Open `buf` (ciphertext || tag) in place; returns the plaintext length.
    fn open(&self, index: u32, last: bool, buf: &mut [u8]) -> Result<usize> {
        let plain = self
            .key
            .open_in_place(self.nonce(index, last), Aad::from(self.aad.as_slice()), buf)
            .map_err(|_| StorageError::BlobIntegrity)?;
        Ok(plain.len())
    }
}

fn new_header() -> Result<[u8; HEADER_LEN]> {
    let mut h = [0u8; HEADER_LEN];
    h[..4].copy_from_slice(MAGIC);
    h[4] = FORMAT_VERSION;
    h[5] = SEGMENT_LOG2;
    aws_lc_rs::rand::fill(&mut h[8..47])?;
    Ok(h)
}

fn parse_header(h: &[u8; HEADER_LEN]) -> Result<()> {
    if &h[..4] != MAGIC
        || h[4] != FORMAT_VERSION
        || h[5] != SEGMENT_LOG2
        || h[6] != 0
        || h[7] != 0
        || h[47] != 0
    {
        return Err(StorageError::BlobIntegrity);
    }
    Ok(())
}

/* --------------------------------------------------------- the file store */

#[derive(Debug, Default)]
struct DeletionGate {
    holds: usize,
    deferred: Vec<BlobId>,
}

/// The blob directory and the blob key.
pub(crate) struct BlobStore {
    root: PathBuf,
    key: Key256,
    gate: Mutex<DeletionGate>,
}

impl fmt::Debug for BlobStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BlobStore").finish_non_exhaustive()
    }
}

fn private_dir(p: &Path) -> Result<()> {
    crate::db::ensure_private_dir(p)
}

/// fsync a directory so a rename into it is durable.
fn sync_dir(dir: &Path) -> Result<()> {
    let f = File::open(dir)?;
    match f.sync_all() {
        Ok(()) => Ok(()),
        // A filesystem that cannot sync a directory reports EINVAL; there is
        // nothing more that can be done for the rename on it.
        Err(e) if e.kind() == ErrorKind::InvalidInput => Ok(()),
        Err(e) => Err(e.into()),
    }
}

impl BlobStore {
    pub(crate) fn open(data_dir: &Path, key: Key256) -> Result<Self> {
        let root = data_dir.join("blobs");
        private_dir(&root)?;
        private_dir(&root.join("tmp"))?;
        Ok(Self {
            root,
            key,
            gate: Mutex::new(DeletionGate::default()),
        })
    }

    pub(crate) fn root(&self) -> &Path {
        &self.root
    }

    pub(crate) fn path_of(&self, id: &BlobId) -> PathBuf {
        self.root
            .join(id.shard())
            .join(format!("{}.{FILE_EXT}", id.as_str()))
    }

    pub(crate) fn create_writer(&self) -> Result<SyncBlobWriter> {
        let id = BlobId::generate()?;
        let tmp_path = self.root.join("tmp").join(format!("{}.tmp", id.as_str()));
        let final_path = self.path_of(&id);
        let mut file = FsOpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp_path)?;
        let header = new_header()?;
        let cipher = SegmentCipher::new(&self.key, &header, &id)?;
        file.write_all(&header)?;
        Ok(SyncBlobWriter {
            id,
            tmp_path,
            final_path,
            file: Some(file),
            cipher,
            buf: Vec::with_capacity(SEGMENT_BYTES + TAG_LEN),
            index: 0,
            plaintext: 0,
            stored: HEADER_LEN as u64,
        })
    }

    pub(crate) fn open_reader(&self, id: &BlobId) -> Result<SyncBlobReader> {
        let mut file = match File::open(self.path_of(id)) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err(StorageError::NotFound("blob"));
            }
            Err(e) => return Err(e.into()),
        };
        let mut header = [0u8; HEADER_LEN];
        read_full(&mut file, &mut header).and_then(|n| {
            if n == HEADER_LEN {
                Ok(())
            } else {
                Err(StorageError::BlobIntegrity)
            }
        })?;
        parse_header(&header)?;
        let cipher = SegmentCipher::new(&self.key, &header, id)?;
        Ok(SyncBlobReader {
            file,
            cipher,
            index: 0,
            done: false,
            buf: vec![0u8; SEGMENT_BYTES + TAG_LEN],
        })
    }

    /// Delete blob files now, or after the running backups finish.
    pub(crate) fn delete_files(&self, ids: Vec<BlobId>) {
        if ids.is_empty() {
            return;
        }
        {
            let mut gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
            if gate.holds > 0 {
                gate.deferred.extend(ids);
                return;
            }
        }
        for id in ids {
            // A file that is already gone is fine; anything else is left
            // for the orphan sweep.
            let _ = fs::remove_file(self.path_of(&id));
        }
    }

    /// Keep blob files from being deleted until the hold is dropped (used
    /// by backups so the files referenced by a snapshot still exist).
    pub(crate) fn hold_deletions(self: &Arc<Self>) -> DeletionHold {
        self.gate
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .holds += 1;
        DeletionHold {
            store: Arc::clone(self),
        }
    }

    /// Every sealed file in place: (id, modification time).
    pub(crate) fn list_files(&self) -> Result<Vec<(BlobId, SystemTime)>> {
        let mut out = Vec::new();
        for shard in fs::read_dir(&self.root)? {
            let shard = shard?;
            let name = shard.file_name();
            if name == "tmp" || !shard.file_type()?.is_dir() {
                continue;
            }
            for f in fs::read_dir(shard.path())? {
                let f = f?;
                let fname = f.file_name();
                let Some(stem) = fname.to_str().and_then(|s| s.strip_suffix(".otb")) else {
                    continue;
                };
                if let Ok(id) = BlobId::new(stem) {
                    let mtime = f.metadata()?.modified().unwrap_or(SystemTime::UNIX_EPOCH);
                    out.push((id, mtime));
                }
            }
        }
        Ok(out)
    }

    /// Remove temp files older than `cutoff` (abandoned writers). Returns the count.
    pub(crate) fn sweep_temp(&self, cutoff: SystemTime) -> Result<u64> {
        let mut n = 0;
        for f in fs::read_dir(self.root.join("tmp"))? {
            let f = f?;
            let mtime = f.metadata()?.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            if mtime < cutoff && fs::remove_file(f.path()).is_ok() {
                n += 1;
            }
        }
        Ok(n)
    }
}

/// See [`BlobStore::hold_deletions`].
pub(crate) struct DeletionHold {
    store: Arc<BlobStore>,
}

impl Drop for DeletionHold {
    fn drop(&mut self) {
        let deferred = {
            let mut gate = self
                .store
                .gate
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            gate.holds = gate.holds.saturating_sub(1);
            if gate.holds == 0 {
                std::mem::take(&mut gate.deferred)
            } else {
                Vec::new()
            }
        };
        self.store.delete_files(deferred);
    }
}

fn read_full(file: &mut File, buf: &mut [u8]) -> Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match file.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(n)
}

/* --------------------------------------------------------- sync writer */

/// Synchronous writer of one sealed blob. Memory is bounded by one segment.
/// The temp file is removed if the writer is dropped unfinished.
pub(crate) struct SyncBlobWriter {
    id: BlobId,
    tmp_path: PathBuf,
    final_path: PathBuf,
    file: Option<File>,
    cipher: SegmentCipher,
    buf: Vec<u8>,
    index: u32,
    plaintext: u64,
    stored: u64,
}

impl SyncBlobWriter {
    pub(crate) fn id(&self) -> &BlobId {
        &self.id
    }

    pub(crate) fn write(&mut self, mut data: &[u8]) -> Result<()> {
        while !data.is_empty() {
            let room = SEGMENT_BYTES - self.buf.len();
            let take = room.min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            self.plaintext += take as u64;
            if self.buf.len() == SEGMENT_BYTES {
                self.flush_segment(false)?;
            }
        }
        Ok(())
    }

    fn flush_segment(&mut self, last: bool) -> Result<()> {
        let file = self.file.as_mut().ok_or(StorageError::Closed)?;
        self.cipher.seal(self.index, last, &mut self.buf)?;
        file.write_all(&self.buf)?;
        self.stored += self.buf.len() as u64;
        self.buf.clear();
        self.index = self
            .index
            .checked_add(1)
            .ok_or(StorageError::Validation("blob too large"))?;
        Ok(())
    }

    /// Seal the final segment, fsync, and move the file into place.
    /// Returns (id, plaintext size, stored size).
    pub(crate) fn finish(mut self) -> Result<(BlobId, u64, u64)> {
        self.flush_segment(true)?;
        let file = self.file.take().ok_or(StorageError::Closed)?;
        file.sync_all()?;
        drop(file);
        let dir = self
            .final_path
            .parent()
            .ok_or(StorageError::Validation("blob path"))?
            .to_path_buf();
        if !dir.exists() {
            private_dir(&dir)?;
            if let Some(root) = dir.parent() {
                sync_dir(root)?;
            }
        }
        fs::rename(&self.tmp_path, &self.final_path)?;
        sync_dir(&dir)?;
        let perms = fs::metadata(&self.final_path)?.permissions();
        if perms.mode() & 0o777 != 0o600 {
            fs::set_permissions(&self.final_path, fs::Permissions::from_mode(0o600))?;
        }
        Ok((self.id.clone(), self.plaintext, self.stored))
    }
}

impl Drop for SyncBlobWriter {
    fn drop(&mut self) {
        if self.file.take().is_some() {
            let _ = fs::remove_file(&self.tmp_path);
        }
    }
}

/* --------------------------------------------------------- sync reader */

/// Synchronous reader of one sealed blob, one authenticated segment at a time.
pub(crate) struct SyncBlobReader {
    file: File,
    cipher: SegmentCipher,
    index: u32,
    done: bool,
    buf: Vec<u8>,
}

impl SyncBlobReader {
    /// The next authenticated plaintext segment, or `None` at the verified end.
    pub(crate) fn next_segment(&mut self) -> Result<Option<Vec<u8>>> {
        if self.done {
            return Ok(None);
        }
        let n = read_full(&mut self.file, &mut self.buf)?;
        if n < TAG_LEN {
            // Truncated: a valid blob always ends with a final segment.
            return Err(StorageError::BlobIntegrity);
        }
        let last = n < SEGMENT_BYTES + TAG_LEN;
        let len = self.cipher.open(self.index, last, &mut self.buf[..n])?;
        let out = self.buf[..len].to_vec();
        if last {
            let mut probe = [0u8; 1];
            if read_full(&mut self.file, &mut probe)? != 0 {
                return Err(StorageError::BlobIntegrity);
            }
            self.done = true;
        } else {
            self.index = self
                .index
                .checked_add(1)
                .ok_or(StorageError::BlobIntegrity)?;
        }
        Ok(Some(out))
    }
}
