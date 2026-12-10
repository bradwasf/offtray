//! The demo fixture packs, embedded at compile time (see `build.rs`).
//!
//! Each persona is two deflate blobs in the binary's read-only data: compact
//! metadata JSON and the concatenated raw messages. A pack is inflated only
//! when a mock account first needs it, then shared by every account of that
//! persona in the process (`Weak` cache: it is freed when the last account
//! goes). Inflating goes straight into the final buffers; the compressed
//! bytes are never copied to the heap.
//!
//! **Rebasing** is applied on read, not stored: a server holds a whole-week
//! shift and derives receive times, `Date` headers and the rewritten
//! `Date:` line from the shared, unmodified pack.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex, Weak};

use bytes::{Bytes, BytesMut};
use offtray_contracts::Instant;
use offtray_contracts::domain::{EmailAddress, MailboxRole};
use offtray_contracts::provider::{ProviderError, ProviderMessageFlags, ProviderMessageHeaders};
use serde::Deserialize;

use crate::Persona;
use crate::mime::header_line_range;
use crate::util::{format_rfc5322, parse_zone};

#[allow(clippy::unreadable_literal)]
mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_sizes.rs"));
}

static PERSONAL_META: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/demo-personal.meta.deflate"));
static PERSONAL_RAW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-personal.raw.deflate"));
static WORK_META: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-work.meta.deflate"));
static WORK_RAW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo-work.raw.deflate"));

/// Inflated sizes are far below this; it bounds a corrupted blob.
const MAX_INFLATED: usize = 64 * 1024 * 1024;

/// Sizes of the embedded packs, for footprint reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmbeddedPackSizes {
    /// Bytes of the original `fixtures/demo-*.json` files.
    pub source_json: usize,
    /// Bytes of the inflated metadata and raw messages.
    pub inflated: usize,
    /// Bytes embedded in the binary (both deflate blobs).
    pub compressed: usize,
}

/// Sizes of both embedded demo packs together.
pub fn embedded_pack_sizes() -> EmbeddedPackSizes {
    use embedded::{
        PERSONAL_COMPRESSED_BYTES, PERSONAL_META_BYTES, PERSONAL_RAW_BYTES,
        PERSONAL_SOURCE_JSON_BYTES, WORK_COMPRESSED_BYTES, WORK_META_BYTES, WORK_RAW_BYTES,
        WORK_SOURCE_JSON_BYTES,
    };
    debug_assert_eq!(
        PERSONAL_META.len() + PERSONAL_RAW.len() + WORK_META.len() + WORK_RAW.len(),
        PERSONAL_COMPRESSED_BYTES + WORK_COMPRESSED_BYTES
    );
    EmbeddedPackSizes {
        source_json: PERSONAL_SOURCE_JSON_BYTES + WORK_SOURCE_JSON_BYTES,
        inflated: PERSONAL_META_BYTES + PERSONAL_RAW_BYTES + WORK_META_BYTES + WORK_RAW_BYTES,
        compressed: PERSONAL_COMPRESSED_BYTES + WORK_COMPRESSED_BYTES,
    }
}

/* -------------------------------------------------------------- JSON shape */

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PackMailbox {
    pub key: String,
    pub role: Option<MailboxRole>,
    pub name: String,
    pub path: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PackIdentity {
    pub key: String,
    pub name: String,
    pub address: String,
    pub is_default: bool,
    pub provider_confirmed: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct PackMailboxes {
    pub labels: Vec<PackMailbox>,
    pub folders: Vec<PackMailbox>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackHeaders {
    message_id: Option<String>,
    in_reply_to: Option<String>,
    references: Vec<String>,
    subject: String,
    date_offset_ms: Option<i64>,
    from: Vec<EmailAddress>,
    to: Vec<EmailAddress>,
    cc: Vec<EmailAddress>,
    bcc: Vec<EmailAddress>,
    reply_to: Vec<EmailAddress>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackMessageJson {
    offset_ms: i64,
    flags: ProviderMessageFlags,
    label_keys: Vec<String>,
    folder_key: String,
    thread_key: String,
    has_attachments: bool,
    snippet: Option<String>,
    size_bytes: u64,
    headers: PackHeaders,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PackJson {
    format_version: u32,
    persona: String,
    seed: String,
    reference_now: i64,
    owner: EmailAddress,
    identities: Vec<PackIdentity>,
    mailboxes: PackMailboxes,
    messages: Vec<PackMessageJson>,
}

/// Owner, identities and mailboxes of a persona (no messages).
#[derive(Debug, Clone)]
pub(crate) struct PackProfile {
    pub seed: String,
    pub reference_now: i64,
    pub owner: EmailAddress,
    pub identities: Vec<PackIdentity>,
    pub mailboxes: PackMailboxes,
}

/// One message of a decoded pack.
#[derive(Debug, Clone)]
pub(crate) struct PackMessage {
    pub offset_ms: i64,
    pub flags: ProviderMessageFlags,
    pub label_keys: Vec<String>,
    pub folder_key: String,
    pub thread_key: String,
    pub has_attachments: bool,
    pub snippet: Option<String>,
    headers: PackHeaders,
    raw: Range<usize>,
    /// Range of the `Date:` line (relative to the message) and its zone.
    date_line: Option<(Range<usize>, i32)>,
}

/// A decoded pack, shared by every account of the persona.
#[derive(Debug)]
pub(crate) struct DemoPack {
    pub profile: PackProfile,
    pub messages: Vec<PackMessage>,
    by_message_id: HashMap<String, u32>,
    raw: Bytes,
}

fn corrupt(what: &str) -> ProviderError {
    ProviderError::permanent("The embedded demo data could not be read.")
        .with_diagnostic(format!("embedded pack: {what}"))
}

fn blobs(persona: Persona) -> (&'static [u8], &'static [u8]) {
    match persona {
        Persona::Personal => (PERSONAL_META, PERSONAL_RAW),
        Persona::Work => (WORK_META, WORK_RAW),
    }
}

fn inflate(blob: &[u8]) -> Result<Vec<u8>, ProviderError> {
    miniz_oxide::inflate::decompress_to_vec_with_limit(blob, MAX_INFLATED)
        .map_err(|_| corrupt("inflate"))
}

fn decode_meta(persona: Persona) -> Result<PackJson, ProviderError> {
    let (meta, _) = blobs(persona);
    let json = inflate(meta)?;
    let pack: PackJson = serde_json::from_slice(&json).map_err(|_| corrupt("metadata"))?;
    if pack.format_version != 1 || pack.persona != persona.as_str() {
        return Err(corrupt("format"));
    }
    Ok(pack)
}

/// Owner, identities and mailboxes only (for the `empty` and `large` datasets).
pub(crate) fn profile(persona: Persona) -> Result<PackProfile, ProviderError> {
    if let Some(pack) = cached(persona) {
        return Ok(pack.profile.clone());
    }
    let pack = decode_meta(persona)?;
    Ok(PackProfile {
        seed: pack.seed,
        reference_now: pack.reference_now,
        owner: pack.owner,
        identities: pack.identities,
        mailboxes: pack.mailboxes,
    })
}

static CACHE: Mutex<[Weak<DemoPack>; 2]> = Mutex::new([Weak::new(), Weak::new()]);

const fn slot(persona: Persona) -> usize {
    match persona {
        Persona::Personal => 0,
        Persona::Work => 1,
    }
}

fn cached(persona: Persona) -> Option<Arc<DemoPack>> {
    CACHE
        .lock()
        .ok()
        .and_then(|c| c.get(slot(persona)).and_then(Weak::upgrade))
}

/// The decoded pack for `persona`, shared while any account holds it.
pub(crate) fn demo_pack(persona: Persona) -> Result<Arc<DemoPack>, ProviderError> {
    let mut cache = CACHE.lock().map_err(|_| corrupt("cache lock"))?;
    if let Some(pack) = cache.get(slot(persona)).and_then(Weak::upgrade) {
        return Ok(pack);
    }
    let pack = Arc::new(decode_pack(persona)?);
    if let Some(entry) = cache.get_mut(slot(persona)) {
        *entry = Arc::downgrade(&pack);
    }
    Ok(pack)
}

fn decode_pack(persona: Persona) -> Result<DemoPack, ProviderError> {
    let meta = decode_meta(persona)?;
    let (_, raw_blob) = blobs(persona);
    let raw = Bytes::from(inflate(raw_blob)?);
    let mut messages = Vec::with_capacity(meta.messages.len());
    let mut by_message_id = HashMap::with_capacity(meta.messages.len());
    let mut at = 0usize;
    for (index, m) in meta.messages.into_iter().enumerate() {
        let len = usize::try_from(m.size_bytes).map_err(|_| corrupt("size"))?;
        let end = at.checked_add(len).ok_or_else(|| corrupt("size"))?;
        let bytes = raw.get(at..end).ok_or_else(|| corrupt("raw length"))?;
        let date_line = header_line_range(bytes, "Date").and_then(|(start, stop)| {
            let line = std::str::from_utf8(bytes.get(start..stop)?).ok()?;
            let zone = parse_zone(line.rsplit(' ').next()?)?;
            Some((start..stop, zone))
        });
        if let Some(id) = &m.headers.message_id {
            by_message_id
                .entry(id.clone())
                .or_insert(u32::try_from(index).map_err(|_| corrupt("count"))?);
        }
        messages.push(PackMessage {
            offset_ms: m.offset_ms,
            flags: m.flags,
            label_keys: m.label_keys,
            folder_key: m.folder_key,
            thread_key: m.thread_key,
            has_attachments: m.has_attachments,
            snippet: m.snippet,
            headers: m.headers,
            raw: at..end,
            date_line,
        });
        at = end;
    }
    if at != raw.len() {
        return Err(corrupt("trailing raw bytes"));
    }
    Ok(DemoPack {
        profile: PackProfile {
            seed: meta.seed,
            reference_now: meta.reference_now,
            owner: meta.owner,
            identities: meta.identities,
            mailboxes: meta.mailboxes,
        },
        messages,
        by_message_id,
        raw,
    })
}

impl DemoPack {
    pub(crate) fn len(&self) -> usize {
        self.messages.len()
    }

    pub(crate) fn index_of_message_id(&self, message_id: &str) -> Option<u32> {
        self.by_message_id.get(message_id).copied()
    }

    /// Receive time after shifting the pack by `shift_ms`.
    pub(crate) fn received_at(&self, i: usize, shift_ms: i64) -> i64 {
        self.messages
            .get(i)
            .map_or(0, |m| self.profile.reference_now + m.offset_ms + shift_ms)
    }

    pub(crate) fn size_bytes(&self, i: usize) -> u64 {
        self.messages
            .get(i)
            .map_or(0, |m| u64::try_from(m.raw.len()).unwrap_or(u64::MAX))
    }

    /// Header metadata with the `Date` rebased by `shift_ms`.
    pub(crate) fn headers(&self, i: usize, shift_ms: i64) -> ProviderMessageHeaders {
        let Some(m) = self.messages.get(i) else {
            return ProviderMessageHeaders::default();
        };
        let h = &m.headers;
        let mut out = ProviderMessageHeaders {
            message_id: h.message_id.clone(),
            in_reply_to: h.in_reply_to.clone(),
            references: h.references.clone(),
            subject: h.subject.clone(),
            date: h.date_offset_ms.and_then(|off| {
                Instant::from_millis(self.profile.reference_now + off + shift_ms).ok()
            }),
            from: h.from.clone(),
            to: h.to.clone(),
            cc: h.cc.clone(),
            bcc: h.bcc.clone(),
            reply_to: h.reply_to.clone(),
            ..ProviderMessageHeaders::default()
        };
        // Topic signals come from the raw message itself, like a real server.
        if let Some(raw) = self.raw.get(m.raw.clone()) {
            crate::mime::apply_signals(raw, &mut out);
        }
        out
    }

    /// The raw message with its `Date:` header rewritten for `shift_ms`
    /// (nothing else changes; with no shift the bytes are the pack's own).
    pub(crate) fn raw(&self, i: usize, shift_ms: i64) -> Bytes {
        let Some(m) = self.messages.get(i) else {
            return Bytes::new();
        };
        let full = self.raw.slice(m.raw.clone());
        let (Some((line, zone)), Some(offset)) = (&m.date_line, m.headers.date_offset_ms) else {
            return full;
        };
        if shift_ms == 0 {
            return full;
        }
        let date = format_rfc5322(self.profile.reference_now + offset + shift_ms, *zone);
        let mut out = BytesMut::with_capacity(full.len() + 8);
        out.extend_from_slice(&full[..line.start]);
        out.extend_from_slice(b"Date: ");
        out.extend_from_slice(date.as_bytes());
        out.extend_from_slice(&full[line.end..]);
        out.freeze()
    }
}
