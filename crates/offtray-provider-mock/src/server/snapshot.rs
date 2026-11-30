//! Durable form of the state that is not re-derivable from the seed:
//! touched rows and tombstones, delivered, sent, appended and draft mail,
//! mailbox changes, the change log (so issued cursors stay valid), the
//! cursor epoch, counters and the dataset anchor.
//!
//! Encoding: `mocksnap1.` + base64(deflate(JSON)). Restored input is
//! validated like any external input; a snapshot of another dataset, seed,
//! size, model or folder layout is refused.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::capabilities::MailboxModel;
use serde::{Deserialize, Serialize};

use super::state::{
    Extra, LogEntry, MailboxState, RowState, SentOutcome, SentRecord, State, SystemFolder,
    pack_flags, unpack_flags,
};
use crate::mime::parse_metadata;
use crate::util::fnv1a64;

const PREFIX: &str = "mocksnap1.";
/// Inflated snapshots larger than this are refused.
const MAX_INFLATED: usize = 512 * 1024 * 1024;

/// Why a snapshot was refused. Display-safe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotError(String);

impl std::fmt::Display for SnapshotError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "mock snapshot refused: {}", self.0)
    }
}

impl std::error::Error for SnapshotError {}

impl SnapshotError {
    pub(crate) fn config() -> Self {
        Self("it belongs to a different dataset, seed, model or folder layout".to_owned())
    }
}

fn err(what: impl Into<String>) -> SnapshotError {
    SnapshotError(what.into())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct SnapConfig {
    pub dataset: String,
    pub persona: Option<String>,
    pub seed: String,
    pub size: u32,
    pub model: MailboxModel,
    pub omit: Vec<SystemFolder>,
    /// The instant the dataset was anchored ("rebased") to.
    pub anchor: i64,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "t", deny_unknown_fields)]
enum RowSnap {
    #[serde(rename = "x")]
    Tomb { row: u32 },
    #[serde(rename = "r")]
    Live {
        row: u32,
        key: String,
        base: Option<u32>,
        /// Index into `blobs` for rows with their own content.
        blob: Option<usize>,
        mb: Vec<String>,
        f: String,
        at: i64,
        cs: u64,
        th: String,
        uid: Option<u32>,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SentSnap {
    id: u64,
    at: i64,
    message_id: String,
    from: String,
    to: Vec<String>,
    identity_key: String,
    bcc_leak: bool,
    outcome: SentOutcome,
    blob: usize,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SnapshotV1 {
    v: u32,
    config: SnapConfig,
    epoch: u32,
    seq: u64,
    log_start: u64,
    next_row: u32,
    next_mailbox_ord: u32,
    next_sent_id: u64,
    live_counter: u64,
    mailboxes: Vec<MailboxState>,
    /// Raw messages (standard base64), shared by rows and sent records.
    blobs: Vec<String>,
    rows: Vec<RowSnap>,
    log: Vec<LogEntry>,
    sent: Vec<SentSnap>,
}

/// Restored rows, key index and thread index.
type RestoredRows = (
    BTreeMap<u32, RowState>,
    HashMap<String, u32>,
    HashMap<String, String>,
);

/// Validated snapshot content, ready to replace a server's state.
pub(crate) struct Restored {
    pub config: SnapConfig,
    epoch: u32,
    seq: u64,
    log_start: u64,
    next_row: u32,
    next_mailbox_ord: u32,
    next_sent_id: u64,
    live_counter: u64,
    mailboxes: Vec<MailboxState>,
    blobs: Vec<Arc<Extra>>,
    rows: Vec<RowSnap>,
    log: Vec<LogEntry>,
    sent: Vec<SentSnap>,
}

impl State {
    pub(crate) fn snapshot(&self, config: SnapConfig) -> String {
        let mut blobs = Interner::default();
        let mut rows = Vec::with_capacity(self.touched.len());
        for r in self.touched.values() {
            if r.removed {
                rows.push(RowSnap::Tomb { row: r.row });
                continue;
            }
            rows.push(RowSnap::Live {
                row: r.row,
                key: r.key.clone(),
                base: r.base,
                blob: r.extra.as_ref().map(|e| blobs.intern(&e.raw)),
                mb: r.mailbox_keys.clone(),
                f: pack_flags(r.flags),
                at: r.received_at,
                cs: r.created_seq,
                th: r.thread_key.clone(),
                uid: r.uid,
            });
        }
        let sent = self
            .sent
            .iter()
            .map(|s| SentSnap {
                id: s.id,
                at: s.at.as_millis(),
                message_id: s.message_id.clone(),
                from: s.envelope_from.clone(),
                to: s.envelope_to.clone(),
                identity_key: s.identity_key.clone(),
                bcc_leak: s.raw_had_bcc_header,
                outcome: s.outcome,
                blob: blobs.intern(&s.raw),
            })
            .collect();
        let snap = SnapshotV1 {
            v: 1,
            config,
            epoch: self.epoch,
            seq: self.seq,
            log_start: self.log_start,
            next_row: self.next_row,
            next_mailbox_ord: self.next_mailbox_ord,
            next_sent_id: self.next_sent_id,
            live_counter: self.live_counter,
            mailboxes: self.mailboxes.clone(),
            blobs: blobs.encoded,
            rows,
            log: self.log.iter().cloned().collect(),
            sent,
        };
        let json = serde_json::to_vec(&snap).unwrap_or_default();
        let compressed = miniz_oxide::deflate::compress_to_vec(&json, 6);
        format!("{PREFIX}{}", STANDARD.encode(compressed))
    }

    /// Replaces the mutable state with validated snapshot content. The seed
    /// must already be anchored at `restored.config.anchor`.
    /// Rows of a snapshot: (touched rows, key index, thread index).
    fn restore_rows(&self, r: &mut Restored) -> Result<RestoredRows, SnapshotError> {
        let base_count = self.base_count();
        let mut touched = BTreeMap::new();
        let mut key_index = HashMap::new();
        let mut extra_threads = HashMap::new();
        for row in std::mem::take(&mut r.rows) {
            match row {
                RowSnap::Tomb { row } => {
                    if row >= base_count {
                        return Err(err("tombstone of an added row"));
                    }
                    touched.insert(row, tombstone(row));
                }
                RowSnap::Live {
                    row,
                    key,
                    base,
                    blob,
                    mb,
                    f,
                    at,
                    cs,
                    th,
                    uid,
                } => {
                    if row >= r.next_row || cs > r.seq {
                        return Err(err("row out of range"));
                    }
                    if base.is_some_and(|b| b >= base_count) {
                        return Err(err("row base out of range"));
                    }
                    let extra = match blob {
                        Some(i) => Some(Arc::clone(r.blobs.get(i).ok_or_else(|| err("blob"))?)),
                        None => None,
                    };
                    if base.is_none() && extra.is_none() {
                        return Err(err("row without content"));
                    }
                    if let Some(id) = extra
                        .as_ref()
                        .and_then(|e| e.meta.headers.message_id.clone())
                    {
                        extra_threads.entry(id).or_insert_with(|| th.clone());
                    }
                    if key_index.insert(key.clone(), row).is_some() {
                        return Err(err("duplicate key"));
                    }
                    let flags = unpack_flags(&f).ok_or_else(|| err("flags"))?;
                    touched.insert(
                        row,
                        RowState {
                            row,
                            key,
                            base,
                            extra,
                            mailbox_keys: mb,
                            flags,
                            received_at: at,
                            created_seq: cs,
                            removed: false,
                            thread_key: th,
                            uid,
                        },
                    );
                }
            }
        }
        Ok((touched, key_index, extra_threads))
    }

    pub(crate) fn apply_restored(&mut self, mut r: Restored) -> Result<(), SnapshotError> {
        let (touched, key_index, extra_threads) = self.restore_rows(&mut r)?;
        let sent = r
            .sent
            .into_iter()
            .map(|s| {
                let raw = r
                    .blobs
                    .get(s.blob)
                    .map(|e| e.raw.clone())
                    .ok_or_else(|| err("sent blob"))?;
                Ok(SentRecord {
                    id: s.id,
                    at: Instant::from_millis(s.at).map_err(|_| err("sent time"))?,
                    message_id: s.message_id,
                    envelope_from: s.from,
                    envelope_to: s.to,
                    identity_key: s.identity_key,
                    raw_had_bcc_header: s.bcc_leak,
                    outcome: s.outcome,
                    raw,
                })
            })
            .collect::<Result<Vec<_>, SnapshotError>>()?;
        self.epoch = r.epoch;
        self.seq = r.seq;
        self.log_start = r.log_start;
        self.next_row = r.next_row;
        self.next_mailbox_ord = r.next_mailbox_ord;
        self.next_sent_id = r.next_sent_id;
        self.live_counter = r.live_counter;
        self.mailboxes = r.mailboxes;
        self.touched = touched;
        self.key_index = key_index;
        self.extra_threads = extra_threads;
        self.log = VecDeque::from(r.log);
        self.sent = sent;
        Ok(())
    }
}

/// A removed seeded row: only its number matters (it is never re-derived).
fn tombstone(row: u32) -> RowState {
    RowState {
        row,
        key: String::new(),
        base: Some(row),
        extra: None,
        mailbox_keys: Vec::new(),
        flags: offtray_contracts::provider::ProviderMessageFlags::default(),
        received_at: 0,
        created_seq: 0,
        removed: true,
        thread_key: String::new(),
        uid: None,
    }
}

/// Raw blobs, deduplicated by content.
#[derive(Default)]
struct Interner {
    encoded: Vec<String>,
    raws: Vec<Bytes>,
    by_hash: HashMap<u64, Vec<usize>>,
}

impl Interner {
    fn intern(&mut self, raw: &Bytes) -> usize {
        let hash = fnv1a64(raw);
        let candidates = self.by_hash.entry(hash).or_default();
        if let Some(i) = candidates
            .iter()
            .copied()
            .find(|i| self.raws.get(*i) == Some(raw))
        {
            return i;
        }
        let index = self.raws.len();
        candidates.push(index);
        self.raws.push(raw.clone());
        self.encoded.push(STANDARD.encode(raw));
        index
    }
}

/// Decodes and validates a snapshot string (shape and internal consistency).
pub(crate) fn decode(snapshot: &str) -> Result<Restored, SnapshotError> {
    let body = snapshot
        .strip_prefix(PREFIX)
        .ok_or_else(|| err("unknown format"))?;
    let compressed = STANDARD
        .decode(body.trim().as_bytes())
        .map_err(|_| err("encoding"))?;
    let json = miniz_oxide::inflate::decompress_to_vec_with_limit(&compressed, MAX_INFLATED)
        .map_err(|_| err("compression"))?;
    let snap: SnapshotV1 = serde_json::from_slice(&json).map_err(|_| err("shape"))?;
    if snap.v != 1 {
        return Err(err("version"));
    }
    if snap.epoch == 0 || snap.log_start > snap.seq {
        return Err(err("counters"));
    }
    let mut keys = HashSet::new();
    let mut last_ord = 0;
    for mb in &snap.mailboxes {
        if !keys.insert(mb.key.as_str()) || mb.ord <= last_ord || mb.ord >= snap.next_mailbox_ord {
            return Err(err("mailboxes"));
        }
        last_ord = mb.ord;
    }
    let mut last_seq = snap.log_start;
    for entry in &snap.log {
        if entry.seq() <= last_seq || entry.seq() > snap.seq {
            return Err(err("change log"));
        }
        last_seq = entry.seq();
    }
    let blobs = snap
        .blobs
        .iter()
        .map(|b| {
            let raw = Bytes::from(STANDARD.decode(b.as_bytes()).map_err(|_| err("blob"))?);
            let meta = parse_metadata(&raw);
            Ok(Arc::new(Extra { raw, meta }))
        })
        .collect::<Result<Vec<_>, SnapshotError>>()?;
    Ok(Restored {
        config: snap.config,
        epoch: snap.epoch,
        seq: snap.seq,
        log_start: snap.log_start,
        next_row: snap.next_row,
        next_mailbox_ord: snap.next_mailbox_ord,
        next_sent_id: snap.next_sent_id,
        live_counter: snap.live_counter,
        mailboxes: snap.mailboxes,
        blobs,
        rows: snap.rows,
        log: snap.log,
        sent: snap.sent,
    })
}
