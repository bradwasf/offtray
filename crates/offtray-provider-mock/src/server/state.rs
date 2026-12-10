//! Provider-side state of one mock account and its primitive operations.
//! Everything here runs under the server's mutex and never awaits.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{MailboxKind, MailboxRole};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::{
    MutableFlag, MutationItemOutcome, MutationItemStatus, MutationOutcome, OutcomeError,
    ProviderError, ProviderMailbox, ProviderMessage, ProviderMessageFlags, ProviderMessageHeaders,
    ProviderMutation,
};
use serde::{Deserialize, Serialize};

use crate::data::{Seed, SeedMeta};
use crate::failures::PartialFailure;
use crate::mime::{ParsedMeta, has_header, parse_metadata};
use crate::util::stable_hex;

/// A system folder a folders-model server can be built without.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SystemFolder {
    Archive,
    /// A server without a Drafts folder (no server drafts).
    Drafts,
    Junk,
    Trash,
}

impl SystemFolder {
    pub(crate) const fn id(self) -> &'static str {
        match self {
            Self::Archive => "archive",
            Self::Drafts => "drafts",
            Self::Junk => "junk",
            Self::Trash => "trash",
        }
    }
}

/// Every flag a message can carry (the contract's [`MutableFlag`] plus the
/// ones only another client or the provider sets).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Flag {
    Seen,
    Flagged,
    Answered,
    Draft,
}

impl From<MutableFlag> for Flag {
    fn from(f: MutableFlag) -> Self {
        match f {
            MutableFlag::Seen => Self::Seen,
            MutableFlag::Flagged => Self::Flagged,
        }
    }
}

pub(crate) fn set_flag(flags: &mut ProviderMessageFlags, flag: Flag, value: bool) {
    match flag {
        Flag::Seen => flags.seen = value,
        Flag::Flagged => flags.flagged = value,
        Flag::Answered => flags.answered = value,
        Flag::Draft => flags.draft = value,
    }
}

pub(crate) fn pack_flags(f: ProviderMessageFlags) -> String {
    [f.seen, f.flagged, f.answered, f.draft]
        .iter()
        .map(|b| if *b { '1' } else { '0' })
        .collect()
}

pub(crate) fn unpack_flags(s: &str) -> Option<ProviderMessageFlags> {
    let b = s.as_bytes();
    if b.len() != 4 || !b.iter().all(|c| *c == b'0' || *c == b'1') {
        return None;
    }
    Some(ProviderMessageFlags {
        seen: b[0] == b'1',
        flagged: b[1] == b'1',
        answered: b[2] == b'1',
        draft: b[3] == b'1',
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MailboxState {
    pub key: String,
    /// Creation order; stable across renames.
    pub ord: u32,
    pub kind: MailboxKind,
    pub role: Option<MailboxRole>,
    pub name: String,
    pub path: Vec<String>,
    pub parent_key: Option<String>,
    pub selectable: bool,
    /// Folders model: UIDVALIDITY-like identity, bumped by a reset.
    pub uid_validity: u32,
    /// Folders model: UIDVALIDITY of the seeded messages.
    pub initial_uid_validity: u32,
    pub uid_next: u32,
    /// Change-log sequence of creation (0 for seeded mailboxes).
    pub created_seq: u64,
    /// Dataset mailbox id (`inbox`, `label:Travel`) when seeded.
    pub logical_id: Option<String>,
}

/// Content of a message not derived from the seed (delivered, sent, appended).
#[derive(Debug)]
pub(crate) struct Extra {
    pub raw: Bytes,
    pub meta: ParsedMeta,
}

#[derive(Debug, Clone)]
pub(crate) struct RowState {
    /// Stable, monotonically assigned row number; never reused.
    pub row: u32,
    pub key: String,
    /// Seed index when the content is a seeded message.
    pub base: Option<u32>,
    pub extra: Option<Arc<Extra>>,
    pub mailbox_keys: Vec<String>,
    pub flags: ProviderMessageFlags,
    pub received_at: i64,
    /// Change-log sequence of creation (0 for seeded rows).
    pub created_seq: u64,
    pub removed: bool,
    pub thread_key: String,
    /// Folders model: UID within the folder.
    pub uid: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum LogEntry {
    Add {
        s: u64,
        row: u32,
    },
    Flags {
        s: u64,
        row: u32,
    },
    Labels {
        s: u64,
        row: u32,
        add: Vec<String>,
        remove: Vec<String>,
    },
    Remove {
        s: u64,
        key: String,
    },
    Mailbox {
        s: u64,
        key: String,
    },
    MailboxRemove {
        s: u64,
        key: String,
    },
    MailboxReset {
        s: u64,
        key: String,
    },
}

impl LogEntry {
    pub(crate) const fn seq(&self) -> u64 {
        match self {
            Self::Add { s, .. }
            | Self::Flags { s, .. }
            | Self::Labels { s, .. }
            | Self::Remove { s, .. }
            | Self::Mailbox { s, .. }
            | Self::MailboxRemove { s, .. }
            | Self::MailboxReset { s, .. } => *s,
        }
    }
}

/// How a submitted message ended up, from the provider's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentOutcome {
    /// Accepted and reported as accepted.
    Accepted,
    /// Accepted by the provider, but the adapter reported `unknown`.
    Ambiguous,
}

/// One message the provider accepted for delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentRecord {
    pub id: u64,
    /// Server clock time of submission.
    pub at: Instant,
    pub message_id: String,
    pub envelope_from: String,
    /// Envelope recipients, including Bcc recipients.
    pub envelope_to: Vec<String>,
    pub identity_key: String,
    /// True if the submitted bytes still had a `Bcc:` header (a leak: the
    /// engine must strip it before sending).
    pub raw_had_bcc_header: bool,
    pub outcome: SentOutcome,
    pub raw: Bytes,
}

/// Delivery chaos for incremental sync: duplicated and/or reordered changes
/// within a batch (deterministic per batch).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Chaos {
    pub duplicate: bool,
    pub reorder: bool,
}

#[derive(Debug)]
pub(crate) struct State {
    pub model: MailboxModel,
    pub seed: Seed,
    pub omit: Vec<SystemFolder>,
    pub max_log: usize,
    pub mailboxes: Vec<MailboxState>,
    pub touched: BTreeMap<u32, RowState>,
    pub key_index: HashMap<String, u32>,
    /// Message-ID -> thread key of rows with their own content.
    pub extra_threads: HashMap<String, String>,
    pub log: VecDeque<LogEntry>,
    pub seq: u64,
    pub log_start: u64,
    pub epoch: u32,
    pub next_row: u32,
    pub next_mailbox_ord: u32,
    pub next_sent_id: u64,
    pub sent: Vec<SentRecord>,
    pub revoked: bool,
    pub live_counter: u64,
    pub chaos: Chaos,
}

fn not_found(what: &str) -> ProviderError {
    ProviderError::not_found(format!("{what} not found."))
}

const LABEL_SYSTEM: [(&str, &str, &str); 5] = [
    ("inbox", "INBOX", "Inbox"),
    ("sent", "SENT", "Sent"),
    ("drafts", "DRAFT", "Drafts"),
    ("junk", "SPAM", "Spam"),
    ("trash", "TRASH", "Trash"),
];

impl State {
    pub(crate) fn new(
        model: MailboxModel,
        seed: Seed,
        omit: Vec<SystemFolder>,
        max_log: usize,
    ) -> Self {
        let next_row = seed.len();
        let mut state = Self {
            model,
            seed,
            omit: if model == MailboxModel::Folders {
                omit
            } else {
                Vec::new()
            },
            max_log: max_log.max(1),
            mailboxes: Vec::new(),
            touched: BTreeMap::new(),
            key_index: HashMap::new(),
            extra_threads: HashMap::new(),
            log: VecDeque::new(),
            seq: 0,
            log_start: 0,
            epoch: 1,
            next_row,
            next_mailbox_ord: 1,
            next_sent_id: 1,
            sent: Vec::new(),
            revoked: false,
            live_counter: 0,
            chaos: Chaos::default(),
        };
        state.seed_mailboxes();
        state
    }

    pub(crate) fn base_count(&self) -> u32 {
        self.seed.len()
    }

    fn seed_mailboxes(&mut self) {
        let profile = Arc::clone(&self.seed.profile);
        let list = match self.model {
            MailboxModel::Labels => &profile.labels,
            MailboxModel::Folders => &profile.folders,
        };
        for mb in list {
            match self.model {
                MailboxModel::Labels => {
                    if mb.id == "archive" {
                        continue;
                    }
                    let system = LABEL_SYSTEM.iter().find(|(id, _, _)| *id == mb.id);
                    let key = system.map_or_else(
                        || format!("Label_{}", self.next_mailbox_ord),
                        |(_, k, _)| (*k).to_owned(),
                    );
                    let (name, path) = system.map_or_else(
                        || (mb.name.clone(), mb.path.clone()),
                        |(_, _, n)| ((*n).to_owned(), vec![(*n).to_owned()]),
                    );
                    let parent_key = self.parent_key_for(&mb.path);
                    self.add_mailbox(MailboxState {
                        key,
                        ord: 0,
                        kind: MailboxKind::Label,
                        role: mb.role,
                        name,
                        path,
                        parent_key,
                        selectable: true,
                        uid_validity: 0,
                        initial_uid_validity: 0,
                        uid_next: 0,
                        created_seq: 0,
                        logical_id: Some(mb.id.clone()),
                    });
                }
                MailboxModel::Folders => {
                    if self.omit.iter().any(|o| o.id() == mb.id) {
                        continue;
                    }
                    let parent_key = self.parent_key_for(&mb.path);
                    self.add_mailbox(MailboxState {
                        key: format!("F{}", self.next_mailbox_ord),
                        ord: 0,
                        kind: MailboxKind::Folder,
                        role: mb.role,
                        name: mb.name.clone(),
                        path: mb.path.clone(),
                        parent_key,
                        selectable: true,
                        uid_validity: 0,
                        initial_uid_validity: 0,
                        uid_next: 0,
                        created_seq: 0,
                        logical_id: Some(mb.id.clone()),
                    });
                }
            }
        }
    }

    fn parent_key_for(&self, path: &[String]) -> Option<String> {
        if path.len() < 2 {
            return None;
        }
        let parent = &path[..path.len() - 1];
        self.mailboxes
            .iter()
            .find(|m| m.path == parent)
            .map(|m| m.key.clone())
    }

    /// Assigns the ordinal and UID counters, then stores the mailbox.
    pub(crate) fn add_mailbox(&mut self, mut m: MailboxState) -> String {
        let ord = self.next_mailbox_ord;
        self.next_mailbox_ord += 1;
        m.ord = ord;
        m.uid_validity = 1000 + ord;
        m.initial_uid_validity = 1000 + ord;
        m.uid_next = self.base_count() + 1;
        let key = m.key.clone();
        self.mailboxes.push(m);
        key
    }

    pub(crate) fn mailbox(&self, key: &str) -> Option<&MailboxState> {
        self.mailboxes.iter().find(|m| m.key == key)
    }

    fn mailbox_mut(&mut self, key: &str) -> Option<&mut MailboxState> {
        self.mailboxes.iter_mut().find(|m| m.key == key)
    }

    fn logical_key(&self, id: &str) -> Option<&str> {
        self.mailboxes
            .iter()
            .find(|m| m.logical_id.as_deref() == Some(id))
            .map(|m| m.key.as_str())
    }

    pub(crate) fn role_key(&self, role: MailboxRole) -> Option<String> {
        self.mailboxes
            .iter()
            .find(|m| m.role == Some(role))
            .map(|m| m.key.clone())
    }

    pub(crate) fn to_provider_mailbox(m: &MailboxState) -> ProviderMailbox {
        ProviderMailbox {
            key: m.key.clone(),
            kind: m.kind,
            role: m.role,
            name: m.name.clone(),
            path: m.path.clone(),
            parent_key: m.parent_key.clone(),
            selectable: m.selectable,
        }
    }

    /* --------------------------------------------------------------- keys */

    fn label_key(row: u32) -> String {
        format!("m{row:08x}")
    }

    fn folder_key(mailbox: &str, uid_validity: u32, uid: u32) -> String {
        format!("{mailbox}/{uid_validity}/{uid}")
    }

    pub(crate) fn thread_key_for(&self, thread_id: &str) -> String {
        format!(
            "t{}",
            stable_hex(&format!("{}:{thread_id}", self.seed.id), 16)
        )
    }

    /* --------------------------------------------------------------- rows */

    /// An untouched seeded row, derived from the seed.
    fn base_row(&self, i: u32) -> Option<RowState> {
        if i >= self.base_count() {
            return None;
        }
        let placement = self.seed.placement(i);
        let (key, mailbox_keys, uid) = match self.model {
            MailboxModel::Labels => {
                let keys = placement
                    .label_ids
                    .iter()
                    .filter_map(|id| self.logical_key(id).map(str::to_owned))
                    .collect();
                (Self::label_key(i), keys, None)
            }
            MailboxModel::Folders => {
                let folder_key = self
                    .logical_key(&placement.folder_id)
                    .or_else(|| self.logical_key("inbox"))?;
                let folder = self.mailbox(folder_key)?;
                let uid = i + 1;
                (
                    Self::folder_key(&folder.key, folder.initial_uid_validity, uid),
                    vec![folder.key.clone()],
                    Some(uid),
                )
            }
        };
        Some(RowState {
            row: i,
            key,
            base: Some(i),
            extra: None,
            mailbox_keys,
            flags: self.seed.flags(i),
            received_at: self.seed.received_at(i),
            created_seq: 0,
            removed: false,
            thread_key: self.thread_key_for(&self.seed.thread_id(i)),
            uid,
        })
    }

    /// Current state of a row, or `None` when it does not exist (any more).
    pub(crate) fn row_at(&self, row: u32) -> Option<RowState> {
        match self.touched.get(&row) {
            Some(t) if t.removed => None,
            Some(t) => Some(t.clone()),
            None => self.base_row(row),
        }
    }

    /// Cheap existence check: (receive time, creation sequence).
    pub(crate) fn row_brief(&self, row: u32) -> Option<(i64, u64)> {
        match self.touched.get(&row) {
            Some(t) if t.removed => None,
            Some(t) => Some((t.received_at, t.created_seq)),
            None if row < self.base_count() => Some((self.seed.received_at(row), 0)),
            None => None,
        }
    }

    /// Live row numbers after `after`, in order (seeded rows, then added rows).
    pub(crate) fn row_ids_after(&self, after: i64) -> impl Iterator<Item = u32> + '_ {
        let start = u32::try_from(after.saturating_add(1).max(0)).unwrap_or(u32::MAX);
        let base = self.base_count();
        let added_from = start.max(base);
        (start..base).chain(
            self.touched
                .range(added_from..)
                .filter(|(_, r)| !r.removed)
                .map(|(row, _)| *row),
        )
    }

    /// Every live row, in row order.
    pub(crate) fn rows(&self) -> impl Iterator<Item = RowState> + '_ {
        self.row_ids_after(-1).filter_map(|r| self.row_at(r))
    }

    /// Mutable stored state of a row (materialises a seeded row).
    fn touch(&mut self, row: u32) -> Option<&mut RowState> {
        if !self.touched.contains_key(&row) {
            let derived = self.base_row(row)?;
            self.key_index.insert(derived.key.clone(), row);
            self.touched.insert(row, derived);
        }
        self.touched.get_mut(&row).filter(|r| !r.removed)
    }

    pub(crate) fn row_by_key(&self, key: &str) -> Option<RowState> {
        if let Some(row) = self.key_index.get(key) {
            return self.row_at(*row).filter(|r| r.key == key);
        }
        let row = match self.model {
            MailboxModel::Labels => {
                let hex = key.strip_prefix('m')?;
                if hex.len() < 8 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return None;
                }
                u32::from_str_radix(hex, 16).ok()?
            }
            MailboxModel::Folders => {
                let mut parts = key.rsplitn(3, '/');
                let uid: u32 = parts.next()?.parse().ok()?;
                parts.next()?.parse::<u32>().ok()?;
                uid.checked_sub(1)?
            }
        };
        if row >= self.base_count() || self.touched.contains_key(&row) {
            return None;
        }
        self.base_row(row).filter(|r| r.key == key)
    }

    pub(crate) fn meta_of(&self, r: &RowState) -> SeedMeta {
        match (&r.extra, r.base) {
            (Some(extra), _) => SeedMeta {
                headers: extra.meta.headers.clone(),
                snippet: extra.meta.snippet.clone(),
                has_attachments: extra.meta.has_attachments,
                size_bytes: u64::try_from(extra.raw.len()).unwrap_or(u64::MAX),
            },
            (None, Some(base)) => self.seed.meta(base),
            (None, None) => SeedMeta {
                headers: ProviderMessageHeaders::default(),
                snippet: None,
                has_attachments: false,
                size_bytes: 0,
            },
        }
    }

    pub(crate) fn raw_of(&self, r: &RowState) -> Bytes {
        match (&r.extra, r.base) {
            (Some(extra), _) => extra.raw.clone(),
            (None, Some(base)) => self.seed.raw(base),
            (None, None) => Bytes::new(),
        }
    }

    pub(crate) fn to_provider_message(&self, r: &RowState) -> ProviderMessage {
        let meta = self.meta_of(r);
        let labels = self.model == MailboxModel::Labels;
        ProviderMessage {
            key: r.key.clone(),
            thread_key: labels.then(|| r.thread_key.clone()),
            mailbox_keys: r.mailbox_keys.clone(),
            flags: r.flags,
            received_at: Instant::from_millis(r.received_at).unwrap_or(Instant::UNIX_EPOCH),
            size_bytes: meta.size_bytes,
            headers: meta.headers,
            // Gmail-like providers supply a snippet; IMAP does not.
            snippet: if labels { meta.snippet } else { None },
            has_attachments: Some(meta.has_attachments),
        }
    }

    /* ---------------------------------------------------------------- log */

    pub(crate) fn append(&mut self, make: impl FnOnce(u64) -> LogEntry) -> u64 {
        self.seq += 1;
        self.log.push_back(make(self.seq));
        while self.log.len() > self.max_log {
            if let Some(dropped) = self.log.pop_front() {
                self.log_start = dropped.seq();
            }
        }
        self.seq
    }

    /// Index of the first log entry with sequence greater than `seq`.
    pub(crate) fn log_index_after(&self, seq: u64) -> usize {
        self.log.partition_point(|e| e.seq() <= seq)
    }

    /* --------------------------------------------------------- primitives */

    /// Creates a row. Folders: in `mailbox_key` with a fresh UID. Labels:
    /// with `labels` (or just `mailbox_key`).
    pub(crate) fn create_row(
        &mut self,
        new: NewRow,
        mailbox_key: &str,
        labels: Option<Vec<String>>,
    ) -> Result<RowState, ProviderError> {
        let NewRow {
            base,
            extra,
            flags,
            received_at,
            thread_key,
        } = new;
        let row = self.next_row;
        let (key, mailbox_keys, uid) = match self.model {
            MailboxModel::Labels => (
                Self::label_key(row),
                labels.unwrap_or_else(|| vec![mailbox_key.to_owned()]),
                None,
            ),
            MailboxModel::Folders => {
                let folder = self
                    .mailbox_mut(mailbox_key)
                    .ok_or_else(|| not_found("Mailbox"))?;
                let uid = folder.uid_next;
                folder.uid_next += 1;
                let key = Self::folder_key(&folder.key, folder.uid_validity, uid);
                (key, vec![folder.key.clone()], Some(uid))
            }
        };
        self.next_row += 1;
        let s = self.append(|s| LogEntry::Add { s, row });
        let state = RowState {
            row,
            key: key.clone(),
            base,
            extra,
            mailbox_keys,
            flags,
            received_at,
            created_seq: s,
            removed: false,
            thread_key,
            uid,
        };
        if let Some(extra) = &state.extra
            && let Some(id) = &extra.meta.headers.message_id
        {
            self.extra_threads
                .entry(id.clone())
                .or_insert_with(|| state.thread_key.clone());
        }
        self.touched.insert(row, state.clone());
        self.key_index.insert(key, row);
        Ok(state)
    }

    /// Removes a row. `silent` skips the log entry (a reset announced it).
    pub(crate) fn remove_row(&mut self, row: u32, silent: bool) {
        let base_count = self.base_count();
        let Some(stored) = self.touch(row) else {
            return;
        };
        stored.removed = true;
        stored.extra = None;
        let key = stored.key.clone();
        self.key_index.remove(&key);
        if row >= base_count {
            self.touched.remove(&row);
        }
        if !silent {
            self.append(|s| LogEntry::Remove { s, key });
        }
    }

    /// Replaces a row's mailbox keys without a log entry.
    pub(crate) fn set_mailbox_keys(&mut self, row: u32, keys: Vec<String>) {
        if let Some(stored) = self.touch(row) {
            stored.mailbox_keys = keys;
        }
    }

    pub(crate) fn set_flags(&mut self, row: u32, add: &[Flag], remove: &[Flag]) -> bool {
        let Some(current) = self.row_at(row) else {
            return false;
        };
        let mut next = current.flags;
        for f in add {
            set_flag(&mut next, *f, true);
        }
        for f in remove {
            set_flag(&mut next, *f, false);
        }
        if next == current.flags {
            return false;
        }
        if let Some(stored) = self.touch(row) {
            stored.flags = next;
        }
        self.append(|s| LogEntry::Flags { s, row });
        true
    }

    pub(crate) fn change_labels(&mut self, row: u32, add: &[String], remove: &[String]) -> bool {
        let Some(current) = self.row_at(row) else {
            return false;
        };
        let mut added: Vec<String> = Vec::new();
        for k in add {
            if !current.mailbox_keys.contains(k) && !remove.contains(k) && !added.contains(k) {
                added.push(k.clone());
            }
        }
        let removed: Vec<String> = remove
            .iter()
            .filter(|k| current.mailbox_keys.contains(k))
            .cloned()
            .collect();
        if added.is_empty() && removed.is_empty() {
            return false;
        }
        if let Some(stored) = self.touch(row) {
            stored.mailbox_keys.retain(|k| !removed.contains(k));
            stored.mailbox_keys.extend(added.iter().cloned());
        }
        self.append(|s| LogEntry::Labels {
            s,
            row,
            add: added,
            remove: removed,
        });
        true
    }

    /// A new row with the content, flags and thread of `r` in folder `to`.
    pub(crate) fn copy_row(&mut self, r: &RowState, to: &str) -> Result<RowState, ProviderError> {
        let new = NewRow {
            base: r.base,
            extra: r.extra.clone(),
            flags: r.flags,
            received_at: r.received_at,
            thread_key: r.thread_key.clone(),
        };
        self.create_row(new, to, None)
    }

    /// Folders model: moves a copy into another folder; it gets a new key.
    fn move_row(&mut self, r: &RowState, to: &str) -> Result<RowState, ProviderError> {
        let copy = self.copy_row(r, to)?;
        self.remove_row(r.row, false);
        Ok(copy)
    }

    /* ---------------------------------------------------------- mutations */

    fn resolve_target(&self, key: &str) -> Result<String, ProviderError> {
        let mb = self
            .mailbox(key)
            .ok_or_else(|| not_found("Target mailbox"))?;
        if !mb.selectable {
            return Err(ProviderError::permanent(
                "The target mailbox cannot hold messages.",
            ));
        }
        Ok(mb.key.clone())
    }

    fn require_role(&self, role: MailboxRole, what: &str) -> Result<String, ProviderError> {
        self.role_key(role).ok_or_else(|| {
            ProviderError::unsupported(format!("This account has no {what} mailbox."))
        })
    }

    /// Applies a mutation with the provider's semantics. Whole-request
    /// problems (unknown or unusable target, missing system mailbox, an
    /// operation the model cannot do) are errors; the rest are per item.
    pub(crate) fn apply_mutation(
        &mut self,
        mutation: &ProviderMutation,
        partial: Option<&PartialFailure>,
    ) -> Result<MutationOutcome, ProviderError> {
        let op = self.plan(mutation)?;
        let mut items = Vec::with_capacity(mutation.keys().len());
        for (index, key) in mutation.keys().iter().enumerate() {
            let Some(row) = self.row_by_key(key) else {
                items.push(item(key, MutationItemStatus::NotFound));
                continue;
            };
            if let Some(category) = partial.and_then(|p| p.category_for(key, index)) {
                items.push(failed(key, category));
                continue;
            }
            items.push(self.apply_planned(&op, &row)?);
        }
        Ok(MutationOutcome { items })
    }

    fn plan(&self, mutation: &ProviderMutation) -> Result<Planned, ProviderError> {
        if let ProviderMutation::SetFlags { add, remove, .. } = mutation {
            return Ok(Planned::Flags {
                add: add.iter().copied().map(Flag::from).collect(),
                remove: remove.iter().copied().map(Flag::from).collect(),
            });
        }
        match self.model {
            MailboxModel::Labels => self.plan_labels(mutation),
            MailboxModel::Folders => self.plan_folders(mutation),
        }
    }

    fn plan_labels(&self, mutation: &ProviderMutation) -> Result<Planned, ProviderError> {
        let inbox = self.require_role(MailboxRole::Inbox, "inbox")?;
        let trash = self.role_key(MailboxRole::Trash);
        let spam = self.role_key(MailboxRole::Junk);
        let system: Vec<String> = trash.iter().chain(spam.iter()).cloned().collect();
        let protected: Vec<String> = [MailboxRole::Sent, MailboxRole::Drafts]
            .into_iter()
            .filter_map(|r| self.role_key(r))
            .collect();
        let others = |keep: &str| -> Vec<String> {
            std::iter::once(inbox.clone())
                .chain(system.iter().filter(|k| *k != keep).cloned())
                .collect()
        };
        let labels = |add: Vec<String>, remove: Vec<String>| Planned::Labels { add, remove };
        Ok(match mutation {
            ProviderMutation::SetFlags { .. } => labels(Vec::new(), Vec::new()),
            ProviderMutation::Archive { .. } => labels(Vec::new(), vec![inbox.clone()]),
            ProviderMutation::RestoreToInbox { .. } => labels(vec![inbox.clone()], system.clone()),
            ProviderMutation::Trash { .. } => {
                let t = self.require_role(MailboxRole::Trash, "trash")?;
                let remove = others(&t);
                labels(vec![t], remove)
            }
            ProviderMutation::Spam { .. } => {
                let s = self.require_role(MailboxRole::Junk, "junk")?;
                let remove = others(&s);
                labels(vec![s], remove)
            }
            ProviderMutation::Move { to_mailbox_key, .. } => {
                let target = self.resolve_target(to_mailbox_key)?;
                if protected.contains(&target) {
                    return Err(ProviderError::permanent(
                        "Messages cannot be moved into this system label.",
                    ));
                }
                if target == inbox {
                    labels(vec![inbox.clone()], system.clone())
                } else {
                    let remove = others(&target);
                    labels(vec![target], remove)
                }
            }
            ProviderMutation::AddMailbox { mailbox_key, .. } => {
                let target = self.resolve_target(mailbox_key)?;
                if protected.contains(&target) {
                    return Err(ProviderError::permanent(
                        "This system label cannot be added.",
                    ));
                }
                labels(vec![target], Vec::new())
            }
            ProviderMutation::RemoveMailbox { mailbox_key, .. } => {
                let target = self.resolve_target(mailbox_key)?;
                if protected.contains(&target) {
                    return Err(ProviderError::permanent(
                        "This system label cannot be removed.",
                    ));
                }
                labels(Vec::new(), vec![target])
            }
        })
    }

    fn plan_folders(&self, mutation: &ProviderMutation) -> Result<Planned, ProviderError> {
        Ok(match mutation {
            ProviderMutation::SetFlags { .. } => Planned::Flags {
                add: Vec::new(),
                remove: Vec::new(),
            },
            ProviderMutation::Archive { .. } => {
                Planned::MoveTo(self.require_role(MailboxRole::Archive, "archive")?)
            }
            ProviderMutation::RestoreToInbox { .. } => {
                Planned::MoveTo(self.require_role(MailboxRole::Inbox, "inbox")?)
            }
            ProviderMutation::Trash { .. } => {
                Planned::MoveTo(self.require_role(MailboxRole::Trash, "trash")?)
            }
            ProviderMutation::Spam { .. } => {
                Planned::MoveTo(self.require_role(MailboxRole::Junk, "junk")?)
            }
            ProviderMutation::Move { to_mailbox_key, .. } => {
                Planned::MoveTo(self.resolve_target(to_mailbox_key)?)
            }
            ProviderMutation::AddMailbox { mailbox_key, .. } => {
                Planned::CopyTo(self.resolve_target(mailbox_key)?)
            }
            ProviderMutation::RemoveMailbox { .. } => {
                // Removing a folder copy would be an expunge: never substituted.
                return Err(ProviderError::unsupported(
                    "Folders cannot remove a message from a mailbox.",
                ));
            }
        })
    }

    fn apply_planned(
        &mut self,
        op: &Planned,
        r: &RowState,
    ) -> Result<MutationItemOutcome, ProviderError> {
        let status = |changed: bool| {
            if changed {
                MutationItemStatus::Applied
            } else {
                MutationItemStatus::Noop
            }
        };
        Ok(match op {
            Planned::Flags { add, remove } => {
                item(&r.key, status(self.set_flags(r.row, add, remove)))
            }
            Planned::Labels { add, remove } => {
                item(&r.key, status(self.change_labels(r.row, add, remove)))
            }
            Planned::MoveTo(to) | Planned::CopyTo(to) => {
                if r.mailbox_keys.first() == Some(to) {
                    return Ok(item(&r.key, MutationItemStatus::Noop));
                }
                let copy = if matches!(op, Planned::MoveTo(_)) {
                    self.move_row(r, to)?
                } else {
                    self.copy_row(r, to)?
                };
                MutationItemOutcome {
                    key: r.key.clone(),
                    status: MutationItemStatus::Applied,
                    new_key: Some(copy.key),
                    new_mailbox_key: Some(to.clone()),
                    error: None,
                }
            }
        })
    }

    /* ------------------------------------------------ append, drafts, send */

    fn thread_for(&self, headers: &ProviderMessageHeaders) -> String {
        let candidates = headers
            .in_reply_to
            .iter()
            .chain(headers.references.iter().rev());
        for id in candidates {
            if let Some(t) = self.extra_threads.get(id) {
                return t.clone();
            }
            if let Some(i) = self.seed.index_of_message_id(id) {
                return self.thread_key_for(&self.seed.thread_id(i));
            }
        }
        format!(
            "t{}",
            stable_hex(
                &format!(
                    "{}:new:{}:{}",
                    self.seed.id,
                    headers.message_id.as_deref().unwrap_or(""),
                    self.next_row
                ),
                16
            )
        )
    }

    /// Stores raw bytes in a mailbox (IMAP APPEND, Gmail `messages.insert`).
    pub(crate) fn append_raw(
        &mut self,
        raw: Bytes,
        mailbox_key: &str,
        flags: ProviderMessageFlags,
        received_at: i64,
        extra_labels: &[String],
    ) -> Result<RowState, ProviderError> {
        if self.mailbox(mailbox_key).is_none() {
            return Err(not_found("Mailbox"));
        }
        for label in extra_labels {
            if self.mailbox(label).is_none() {
                return Err(not_found("Mailbox"));
            }
        }
        let meta = parse_metadata(&raw);
        let thread = self.thread_for(&meta.headers);
        let labels = (self.model == MailboxModel::Labels).then(|| {
            let mut keys = vec![mailbox_key.to_owned()];
            keys.extend(extra_labels.iter().filter(|k| *k != mailbox_key).cloned());
            keys
        });
        let new = NewRow {
            base: None,
            extra: Some(Arc::new(Extra { raw, meta })),
            flags,
            received_at,
            thread_key: thread,
        };
        self.create_row(new, mailbox_key, labels)
    }

    pub(crate) fn is_draft(&self, r: &RowState) -> bool {
        r.flags.draft
            || self
                .role_key(MailboxRole::Drafts)
                .is_some_and(|d| r.mailbox_keys.contains(&d))
    }

    pub(crate) fn save_draft(
        &mut self,
        raw: Bytes,
        replace_key: Option<&str>,
        now: i64,
    ) -> Result<RowState, ProviderError> {
        let drafts = self.require_role(MailboxRole::Drafts, "drafts")?;
        let flags = ProviderMessageFlags {
            seen: true,
            draft: true,
            ..ProviderMessageFlags::default()
        };
        let state = self.append_raw(raw, &drafts, flags, now, &[])?;
        if let Some(old) = replace_key.and_then(|k| self.row_by_key(k))
            && self.is_draft(&old)
        {
            self.remove_row(old.row, false);
        }
        Ok(state)
    }

    /// Deletes a draft. An unknown key is a no-op; a non-draft is refused.
    pub(crate) fn delete_draft(&mut self, key: &str) -> Result<bool, ProviderError> {
        let Some(r) = self.row_by_key(key) else {
            return Ok(false);
        };
        if !self.is_draft(&r) {
            return Err(ProviderError::permanent("This message is not a draft."));
        }
        self.remove_row(r.row, false);
        Ok(true)
    }

    /// Records a submission. A labels provider saves the Sent copy itself.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn submit(
        &mut self,
        raw: Bytes,
        envelope_from: &str,
        envelope_to: &[String],
        identity_key: &str,
        message_id: &str,
        outcome: SentOutcome,
        now: i64,
    ) -> Result<(), ProviderError> {
        let id = self.next_sent_id;
        self.next_sent_id += 1;
        self.sent.push(SentRecord {
            id,
            at: Instant::from_millis(now).unwrap_or(Instant::UNIX_EPOCH),
            message_id: message_id.to_owned(),
            envelope_from: envelope_from.to_owned(),
            envelope_to: envelope_to.to_vec(),
            identity_key: identity_key.to_owned(),
            raw_had_bcc_header: has_header(&raw, "Bcc"),
            outcome,
            raw: raw.clone(),
        });
        if self.model == MailboxModel::Labels
            && let Some(sent) = self.role_key(MailboxRole::Sent)
        {
            let flags = ProviderMessageFlags {
                seen: true,
                ..ProviderMessageFlags::default()
            };
            self.append_raw(raw, &sent, flags, now, &[])?;
        }
        Ok(())
    }
}

/// Content and state of a row about to be created.
pub(crate) struct NewRow {
    pub base: Option<u32>,
    pub extra: Option<Arc<Extra>>,
    pub flags: ProviderMessageFlags,
    pub received_at: i64,
    pub thread_key: String,
}

enum Planned {
    Flags {
        add: Vec<Flag>,
        remove: Vec<Flag>,
    },
    Labels {
        add: Vec<String>,
        remove: Vec<String>,
    },
    MoveTo(String),
    CopyTo(String),
}

fn item(key: &str, status: MutationItemStatus) -> MutationItemOutcome {
    MutationItemOutcome {
        key: key.to_owned(),
        status,
        new_key: None,
        new_mailbox_key: None,
        error: None,
    }
}

fn failed(key: &str, category: ErrorCategory) -> MutationItemOutcome {
    MutationItemOutcome {
        error: Some(OutcomeError {
            category,
            message: "Injected item failure.".to_owned(),
        }),
        ..item(key, MutationItemStatus::Failed)
    }
}
