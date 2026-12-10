//! The fake mailbox: a folder tree with Graph's well-known folders, messages
//! with immutable ids (an id never changes when a message moves; a copy gets
//! a new id), and a change sequence that drives replayable delta tokens.
//!
//! Delta model, per folder: every change bumps a global sequence number and
//! stamps the message; a message leaving a folder (move, delete) leaves a
//! tombstone there. The first round of a folder lists the messages stamped
//! at or before the round's start; later rounds report messages stamped
//! after the previous round (upserts) and tombstones from that interval
//! (`@removed`). Pages are keyset-paginated by id, so tokens can be replayed
//! and a change during a round is reported in the next round at the latest.
//! [`Mailbox::expire_delta_tokens`] invalidates every outstanding token.

use std::collections::{BTreeMap, HashMap};

use bytes::Bytes;
use serde_json::{Map, Value, json};

use crate::mime;

/// The well-known folders the fake creates, with their display names.
pub const WELL_KNOWN: [(&str, &str); 8] = [
    ("inbox", "Inbox"),
    ("archive", "Archive"),
    ("sentitems", "Sent Items"),
    ("drafts", "Drafts"),
    ("deleteditems", "Deleted Items"),
    ("junkemail", "Junk Email"),
    ("outbox", "Outbox"),
    ("conversationhistory", "Conversation History"),
];

/// A mail folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folder {
    pub id: String,
    pub display_name: String,
    pub parent_id: String,
    pub well_known: Option<String>,
    pub hidden: bool,
    /// Sequence of the last change to this folder (name, parent).
    pub seq: u64,
}

/// `flag.flagStatus` values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FlagStatus {
    NotFlagged,
    Flagged,
    Complete,
}

impl FlagStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotFlagged => "notFlagged",
            Self::Flagged => "flagged",
            Self::Complete => "complete",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "notFlagged" => Some(Self::NotFlagged),
            "flagged" => Some(Self::Flagged),
            "complete" => Some(Self::Complete),
            _ => None,
        }
    }
}

/// One message (one folder copy; copies are separate messages).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMessage {
    pub id: String,
    pub folder: String,
    pub raw: Bytes,
    /// Epoch milliseconds (Graph reports whole seconds).
    pub received_ms: i64,
    pub is_read: bool,
    pub flag: FlagStatus,
    pub is_draft: bool,
    pub conversation_id: String,
    pub internet_message_id: Option<String>,
    /// Sequence of the last change.
    pub seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Tombstone {
    folder: String,
    id: String,
    seq: u64,
}

/// A message accepted by `sendMail`: the recipients Graph would deliver to
/// (the To, Cc and Bcc fields of the MIME message).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentRecord {
    pub message_id: Option<String>,
    pub to: Vec<String>,
    pub raw: Bytes,
}

/// A `DELETE /me/messages/{id}` the fake carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeleteRecord {
    pub id: String,
    pub was_draft: bool,
}

/// One item of a delta page.
#[derive(Debug, Clone, PartialEq)]
pub enum DeltaItem {
    Upsert(Value),
    Removed(String),
}

/// A page of a delta query.
#[derive(Debug, Clone, PartialEq)]
pub struct DeltaPage {
    pub items: Vec<DeltaItem>,
    /// Exactly one of `next` (a `$skiptoken`) and `delta` (a `$deltatoken`).
    pub next: Option<String>,
    pub delta: Option<String>,
}

/// Why a delta request failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaError {
    /// The token is from before [`Mailbox::expire_delta_tokens`] (410).
    Expired,
    /// The token does not parse (400).
    Malformed,
    /// The folder does not exist (404).
    NoFolder,
}

/// Opaque state carried by the fake's skip and delta tokens.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Token {
    epoch: u64,
    folder: String,
    /// Lower bound (exclusive) of the round; `None` for a first round.
    from: Option<u64>,
    /// Upper bound (inclusive) of the round; `None` in a delta token.
    upto: Option<u64>,
    after: Option<String>,
    /// `receivedDateTime ge` filter, epoch milliseconds.
    ge: Option<i64>,
    select: Option<String>,
}

fn encode_token(t: &Token) -> String {
    use base64::Engine as _;
    let v = json!({
        "e": t.epoch, "f": t.folder, "from": t.from, "upto": t.upto,
        "after": t.after, "ge": t.ge, "sel": t.select,
    });
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string())
}

fn decode_token(s: &str) -> Option<Token> {
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s)
        .ok()?;
    let v: Value = serde_json::from_slice(&bytes).ok()?;
    Some(Token {
        epoch: v.get("e")?.as_u64()?,
        folder: v.get("f")?.as_str()?.to_owned(),
        from: v.get("from").and_then(Value::as_u64),
        upto: v.get("upto").and_then(Value::as_u64),
        after: v.get("after").and_then(Value::as_str).map(str::to_owned),
        ge: v.get("ge").and_then(Value::as_i64),
        select: v.get("sel").and_then(Value::as_str).map(str::to_owned),
    })
}

/// `YYYY-MM-DDTHH:MM:SSZ` of epoch milliseconds (whole seconds, as Graph).
pub fn iso(ms: i64) -> String {
    let secs = ms.div_euclid(1000);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    // Civil-from-days (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Epoch milliseconds of `YYYY-MM-DDTHH:MM:SS[.fff]Z`.
pub fn parse_iso(text: &str) -> Option<i64> {
    let text = text.strip_suffix('Z')?;
    let (date, time) = text.split_once('T')?;
    let mut dates = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (
        dates.next()?.ok()?,
        dates.next()?.ok()?,
        dates.next()?.ok()?,
    );
    let (hms, frac) = time.split_once('.').unwrap_or((time, ""));
    let mut times = hms.split(':').map(str::parse::<i64>);
    let (hh, mm, ss) = (
        times.next()?.ok()?,
        times.next()?.ok()?,
        times.next()?.ok()?,
    );
    let shifted = if month <= 2 { year - 1 } else { year };
    let era = shifted.div_euclid(400);
    let yoe = shifted - era * 400;
    let mp = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let millis: i64 = format!("{frac:0<3}").get(..3)?.parse().ok()?;
    Some(((days * 86_400 + hh * 3600 + mm * 60 + ss) * 1000) + millis)
}

fn recipients(fields: &[(String, String)], name: &str) -> Value {
    Value::Array(
        mime::mailboxes(mime::field(fields, name).unwrap_or_default())
            .into_iter()
            .map(|(n, a)| json!({ "emailAddress": { "name": n.unwrap_or_else(|| a.clone()), "address": a } }))
            .collect(),
    )
}

/// The fake account.
#[derive(Debug)]
pub struct Mailbox {
    pub email: String,
    pub display_name: String,
    /// Id of the hidden root ("Top of Information Store").
    pub root_id: String,
    pub folders: Vec<Folder>,
    pub messages: BTreeMap<String, StoredMessage>,
    tombstones: Vec<Tombstone>,
    folder_tombstones: Vec<(String, u64)>,
    pub seq: u64,
    epoch: u64,
    pub sent: Vec<SentRecord>,
    pub deletes: Vec<DeleteRecord>,
    /// `permanentDelete` requests (always refused).
    pub permanent_delete_attempts: u64,
    /// Message delta pages of this size whatever `odata.maxpagesize` asks
    /// (Graph treats the preference as a hint).
    pub message_page_override: Option<usize>,
    conversations: HashMap<String, String>,
    counter: u64,
}

impl Mailbox {
    /// A mailbox with the well-known folders (and an archive folder unless
    /// `with_archive` is false).
    pub fn new(email: &str, with_archive: bool) -> Self {
        let mut m = Self {
            email: email.to_owned(),
            display_name: "Fake Owner".to_owned(),
            root_id: "AQMkADAwATZmZmRootFolderAAA=".to_owned(),
            folders: Vec::new(),
            messages: BTreeMap::new(),
            tombstones: Vec::new(),
            folder_tombstones: Vec::new(),
            seq: 0,
            epoch: 1,
            sent: Vec::new(),
            deletes: Vec::new(),
            permanent_delete_attempts: 0,
            message_page_override: None,
            conversations: HashMap::new(),
            counter: 0,
        };
        for (wk, name) in WELL_KNOWN {
            if wk == "archive" && !with_archive {
                continue;
            }
            let root = m.root_id.clone();
            let id = m.create_folder_in(name, &root);
            if let Some(f) = m.folders.iter_mut().find(|f| f.id == id) {
                f.well_known = Some(wk.to_owned());
            }
        }
        // A hidden system folder that clients must not show.
        let root = m.root_id.clone();
        let hidden = m.create_folder_in("Sync Issues", &root);
        if let Some(f) = m.folders.iter_mut().find(|f| f.id == hidden) {
            f.hidden = true;
            f.well_known = Some("syncissues".to_owned());
        }
        m
    }

    fn bump(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.counter += 1;
        // Graph ids are base64-like and may contain '-', '_' and '='.
        format!("{prefix}-fake_{:06}AAA=", self.counter)
    }

    /* ---------------------------------------------------------- folders */

    /// A folder by id or well-known name.
    pub fn folder(&self, id_or_name: &str) -> Option<&Folder> {
        self.folders.iter().find(|f| {
            f.id == id_or_name
                || f.well_known
                    .as_deref()
                    .is_some_and(|w| w.eq_ignore_ascii_case(id_or_name))
        })
    }

    /// Id of a well-known folder.
    pub fn well_known_id(&self, name: &str) -> Option<String> {
        self.folder(name).map(|f| f.id.clone())
    }

    /// Creates a folder under `parent_id` (the root when it is unknown).
    pub fn create_folder_in(&mut self, name: &str, parent_id: &str) -> String {
        let id = self.next_id("AAMkFolder");
        let seq = self.bump();
        self.folders.push(Folder {
            id: id.clone(),
            display_name: name.to_owned(),
            parent_id: parent_id.to_owned(),
            well_known: None,
            hidden: false,
            seq,
        });
        id
    }

    /// Creates a top-level user folder.
    pub fn create_folder(&mut self, name: &str) -> String {
        let root = self.root_id.clone();
        self.create_folder_in(name, &root)
    }

    pub fn rename_folder(&mut self, id: &str, name: &str) -> bool {
        let seq = self.bump();
        self.folders
            .iter_mut()
            .find(|f| f.id == id)
            .map(|f| {
                name.clone_into(&mut f.display_name);
                f.seq = seq;
            })
            .is_some()
    }

    /// Deletes a folder, its subfolders and their messages.
    pub fn delete_folder(&mut self, id: &str) -> bool {
        let Some(pos) = self.folders.iter().position(|f| f.id == id) else {
            return false;
        };
        let folder = self.folders.remove(pos);
        let seq = self.bump();
        self.folder_tombstones.push((folder.id.clone(), seq));
        let children: Vec<String> = self
            .folders
            .iter()
            .filter(|f| f.parent_id == folder.id)
            .map(|f| f.id.clone())
            .collect();
        for c in children {
            self.delete_folder(&c);
        }
        let ids: Vec<String> = self
            .messages
            .values()
            .filter(|m| m.folder == folder.id)
            .map(|m| m.id.clone())
            .collect();
        for i in ids {
            self.remove(&i);
        }
        true
    }

    /// A folder in Graph's JSON shape.
    pub fn folder_json(&self, f: &Folder) -> Value {
        let in_folder = self.messages.values().filter(|m| m.folder == f.id);
        let total = in_folder.clone().count();
        let unread = in_folder.filter(|m| !m.is_read).count();
        json!({
            "id": f.id,
            "displayName": f.display_name,
            "parentFolderId": f.parent_id,
            "childFolderCount": self.folders.iter().filter(|c| c.parent_id == f.id).count(),
            "unreadItemCount": unread,
            "totalItemCount": total,
            "isHidden": f.hidden,
        })
    }

    /// A page of `mailFolders/delta`. The first round lists every folder
    /// (including hidden ones; clients filter on `isHidden`); a delta token
    /// reports folders changed or removed since.
    pub fn folders_delta(
        &self,
        skip: Option<&str>,
        delta: Option<&str>,
        page: usize,
    ) -> Result<DeltaPage, DeltaError> {
        let token = match skip.or(delta) {
            Some(t) => Some(decode_token(t).ok_or(DeltaError::Malformed)?),
            None => None,
        };
        if let Some(t) = &token
            && t.epoch != self.epoch
        {
            return Err(DeltaError::Expired);
        }
        let (from, upto, after) = match (&token, skip.is_some()) {
            (Some(t), true) => (t.from, t.upto.unwrap_or(self.seq), t.after.clone()),
            (Some(t), false) => (t.from, self.seq, None),
            (None, _) => (None, self.seq, None),
        };
        let mut items: BTreeMap<String, DeltaItem> = BTreeMap::new();
        for f in &self.folders {
            if f.seq <= upto && from.is_none_or(|lo| f.seq > lo) {
                items.insert(f.id.clone(), DeltaItem::Upsert(self.folder_json(f)));
            }
        }
        if let Some(lo) = from {
            for (id, seq) in &self.folder_tombstones {
                if *seq > lo && *seq <= upto && !items.contains_key(id) {
                    items.insert(id.clone(), DeltaItem::Removed(id.clone()));
                }
            }
        }
        Ok(self.page_of(
            items,
            after.as_deref(),
            page,
            &Token {
                epoch: self.epoch,
                folder: String::new(),
                from,
                upto: Some(upto),
                after: None,
                ge: None,
                select: None,
            },
        ))
    }

    fn page_of(
        &self,
        items: BTreeMap<String, DeltaItem>,
        after: Option<&str>,
        page: usize,
        round: &Token,
    ) -> DeltaPage {
        let remaining: Vec<(String, DeltaItem)> = items
            .into_iter()
            .filter(|(id, _)| after.is_none_or(|a| id.as_str() > a))
            .collect();
        let more = remaining.len() > page;
        let taken: Vec<(String, DeltaItem)> = remaining.into_iter().take(page).collect();
        let last = taken.last().map(|(id, _)| id.clone());
        let items = taken.into_iter().map(|(_, i)| i).collect();
        if more {
            DeltaPage {
                items,
                next: Some(encode_token(&Token {
                    after: last,
                    ..round.clone()
                })),
                delta: None,
            }
        } else {
            DeltaPage {
                items,
                next: None,
                delta: Some(encode_token(&Token {
                    epoch: self.epoch,
                    folder: round.folder.clone(),
                    from: round.upto,
                    upto: None,
                    after: None,
                    ge: round.ge,
                    select: round.select.clone(),
                })),
            }
        }
    }

    /* --------------------------------------------------------- messages */

    fn conversation_for(&mut self, fields: &[(String, String)]) -> String {
        let mut refs = mime::msg_ids(mime::field(fields, "in-reply-to").unwrap_or_default());
        refs.extend(mime::msg_ids(
            mime::field(fields, "references").unwrap_or_default(),
        ));
        let found = refs.iter().find_map(|r| self.conversations.get(r).cloned());
        let conv = found.unwrap_or_else(|| self.next_id("AAQkConv"));
        if let Some(own) = mime::field(fields, "message-id").and_then(|v| mime::msg_ids(v).pop()) {
            self.conversations
                .entry(own)
                .or_insert_with(|| conv.clone());
        }
        conv
    }

    /// Stores a message in `folder`; returns its id.
    pub fn insert(
        &mut self,
        raw: Bytes,
        folder: &str,
        received_ms: i64,
        is_read: bool,
        flag: FlagStatus,
        is_draft: bool,
    ) -> String {
        let fields = mime::header_fields(&raw);
        let id = self.next_id("AAMkMsg");
        let conversation_id = self.conversation_for(&fields);
        let internet_message_id =
            mime::field(&fields, "message-id").and_then(|v| mime::msg_ids(v).pop());
        let seq = self.bump();
        self.messages.insert(
            id.clone(),
            StoredMessage {
                id: id.clone(),
                folder: folder.to_owned(),
                raw,
                // Graph keeps whole seconds.
                received_ms: received_ms.div_euclid(1000) * 1000,
                is_read,
                flag,
                is_draft,
                conversation_id,
                internet_message_id,
                seq,
            },
        );
        id
    }

    pub fn find_by_message_id(&self, message_id: &str) -> Vec<String> {
        self.messages
            .values()
            .filter(|m| m.internet_message_id.as_deref() == Some(message_id))
            .map(|m| m.id.clone())
            .collect()
    }

    /// Changes read state and flag as another client would.
    pub fn update(&mut self, id: &str, is_read: Option<bool>, flag: Option<FlagStatus>) -> bool {
        if !self.messages.contains_key(id) {
            return false;
        }
        let seq = self.bump();
        if let Some(m) = self.messages.get_mut(id) {
            if let Some(r) = is_read {
                m.is_read = r;
            }
            if let Some(f) = flag {
                m.flag = f;
            }
            m.seq = seq;
        }
        true
    }

    /// Moves a message, keeping its (immutable) id.
    pub fn move_to(&mut self, id: &str, folder: &str) -> bool {
        let Some(old) = self.messages.get(id).map(|m| m.folder.clone()) else {
            return false;
        };
        if old == folder {
            return true;
        }
        let seq = self.bump();
        self.tombstones.push(Tombstone {
            folder: old,
            id: id.to_owned(),
            seq,
        });
        if let Some(m) = self.messages.get_mut(id) {
            folder.clone_into(&mut m.folder);
            m.seq = seq;
        }
        true
    }

    /// Copies a message into `folder`; returns the copy's new id.
    pub fn copy_to(&mut self, id: &str, folder: &str) -> Option<String> {
        let original = self.messages.get(id)?.clone();
        let new_id = self.next_id("AAMkMsg");
        let seq = self.bump();
        self.messages.insert(
            new_id.clone(),
            StoredMessage {
                id: new_id.clone(),
                folder: folder.to_owned(),
                seq,
                ..original
            },
        );
        Some(new_id)
    }

    /// Removes a message (deleted by another client or by `DELETE`).
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(m) = self.messages.remove(id) else {
            return false;
        };
        let seq = self.bump();
        self.tombstones.push(Tombstone {
            folder: m.folder,
            id: id.to_owned(),
            seq,
        });
        true
    }

    /// Every delta token issued so far stops working (`410 Gone`).
    pub fn expire_delta_tokens(&mut self) {
        self.epoch += 1;
    }

    /// A message in Graph's JSON shape, limited to `select` (comma-separated)
    /// when given.
    pub fn message_json(&self, m: &StoredMessage, select: Option<&str>) -> Value {
        let fields = mime::header_fields(&m.raw);
        let from = recipients(&fields, "from");
        let mut v = json!({
            "@odata.etag": format!("W/\"CQAAABYAAAD{}\"", m.seq),
            "id": m.id,
            "createdDateTime": iso(m.received_ms),
            "lastModifiedDateTime": iso(m.received_ms),
            "changeKey": format!("CQAAABYAAAD{}", m.seq),
            "receivedDateTime": iso(m.received_ms),
            "sentDateTime": iso(m.received_ms),
            "hasAttachments": mime::field(&fields, "content-type")
                .is_some_and(|c| c.to_ascii_lowercase().starts_with("multipart/mixed")),
            "internetMessageId": m.internet_message_id,
            "subject": mime::field(&fields, "subject").unwrap_or_default(),
            "bodyPreview": mime::body_preview(&m.raw),
            "importance": "normal",
            "parentFolderId": m.folder,
            "conversationId": m.conversation_id,
            "isRead": m.is_read,
            "isDraft": m.is_draft,
            "flag": { "flagStatus": m.flag.as_str() },
            "from": from.as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null),
            "sender": from.as_array().and_then(|a| a.first()).cloned().unwrap_or(Value::Null),
            "toRecipients": recipients(&fields, "to"),
            "ccRecipients": recipients(&fields, "cc"),
            "bccRecipients": recipients(&fields, "bcc"),
            "replyTo": recipients(&fields, "reply-to"),
            // Graph's only list signal: true when List-Unsubscribe is usable.
            "unsubscribeEnabled": mime::field(&fields, "list-unsubscribe")
                .is_some_and(|v| !v.trim().is_empty()),
        });
        if let (Some(select), Some(obj)) = (select, v.as_object_mut()) {
            let keep: Vec<&str> = select.split(',').map(str::trim).collect();
            let filtered: Map<String, Value> = obj
                .iter()
                .filter(|(k, _)| *k == "id" || k.starts_with('@') || keep.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            *obj = filtered;
        }
        v
    }

    /// A page of `mailFolders/{folder}/messages/delta`.
    #[allow(clippy::too_many_arguments)]
    pub fn messages_delta(
        &self,
        folder: &str,
        skip: Option<&str>,
        delta: Option<&str>,
        ge: Option<i64>,
        select: Option<&str>,
        page: usize,
    ) -> Result<DeltaPage, DeltaError> {
        let folder = self.folder(folder).ok_or(DeltaError::NoFolder)?.id.clone();
        let token = match skip.or(delta) {
            Some(t) => Some(decode_token(t).ok_or(DeltaError::Malformed)?),
            None => None,
        };
        if let Some(t) = &token {
            if t.epoch != self.epoch {
                return Err(DeltaError::Expired);
            }
            if t.folder != folder {
                return Err(DeltaError::Malformed);
            }
        }
        // Query options are encoded into the token, as Graph does.
        let (from, upto, after, ge, select) = match (&token, skip.is_some()) {
            (Some(t), true) => (
                t.from,
                t.upto.unwrap_or(self.seq),
                t.after.clone(),
                t.ge,
                t.select.clone(),
            ),
            (Some(t), false) => (t.from, self.seq, None, t.ge, t.select.clone()),
            (None, _) => (None, self.seq, None, ge, select.map(str::to_owned)),
        };
        let mut items: BTreeMap<String, DeltaItem> = BTreeMap::new();
        for m in self.messages.values() {
            if m.folder == folder
                && m.seq <= upto
                && from.is_none_or(|lo| m.seq > lo)
                && ge.is_none_or(|g| m.received_ms >= g)
            {
                items.insert(
                    m.id.clone(),
                    DeltaItem::Upsert(self.message_json(m, select.as_deref())),
                );
            }
        }
        if let Some(lo) = from {
            for t in &self.tombstones {
                if t.folder == folder && t.seq > lo && t.seq <= upto && !items.contains_key(&t.id) {
                    let back = self
                        .messages
                        .get(&t.id)
                        .is_some_and(|m| m.folder == folder && m.seq <= upto);
                    if !back {
                        items.insert(t.id.clone(), DeltaItem::Removed(t.id.clone()));
                    }
                }
            }
        }
        Ok(self.page_of(
            items,
            after.as_deref(),
            page,
            &Token {
                epoch: self.epoch,
                folder,
                from,
                upto: Some(upto),
                after: None,
                ge,
                select,
            },
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_round_trips() {
        for ms in [0, 1_768_478_400_000, 951_782_400_000, -86_400_000] {
            assert_eq!(parse_iso(&iso(ms)), Some(ms), "{ms}");
        }
        assert_eq!(iso(1_768_478_400_000), "2026-01-15T12:00:00Z");
        assert_eq!(
            parse_iso("2026-01-15T12:00:00.250Z"),
            Some(1_768_478_400_250)
        );
    }

    fn raw(id: &str) -> Bytes {
        Bytes::from(format!(
            "Message-ID: <{id}@fake.example>\r\nSubject: s\r\nFrom: a@example.com\r\n\r\nbody\r\n"
        ))
    }

    #[test]
    fn delta_rounds_report_changes_once() {
        let mut m = Mailbox::new("owner@example.com", true);
        let inbox = m.well_known_id("inbox").unwrap_or_default();
        let archive = m.well_known_id("archive").unwrap_or_default();
        let a = m.insert(raw("a"), &inbox, 0, false, FlagStatus::NotFlagged, false);
        let _b = m.insert(raw("b"), &inbox, 0, false, FlagStatus::NotFlagged, false);
        let p1 = m
            .messages_delta("inbox", None, None, None, None, 1)
            .unwrap_or_else(|_| DeltaPage {
                items: vec![],
                next: None,
                delta: None,
            });
        assert_eq!(p1.items.len(), 1);
        let next = p1.next.clone().unwrap_or_default();
        // A replayed token returns the same page.
        let again = m.messages_delta("inbox", Some(&next), None, None, None, 1);
        let p2 = m.messages_delta("inbox", Some(&next), None, None, None, 1);
        assert_eq!(again, p2);
        let p2 = p2.unwrap_or_else(|_| DeltaPage {
            items: vec![],
            next: None,
            delta: None,
        });
        let delta = p2.delta.clone().unwrap_or_default();
        assert!(m.move_to(&a, &archive));
        let p3 = m
            .messages_delta("inbox", None, Some(&delta), None, None, 10)
            .unwrap_or_else(|_| DeltaPage {
                items: vec![],
                next: None,
                delta: None,
            });
        assert_eq!(p3.items, vec![DeltaItem::Removed(a.clone())]);
        m.expire_delta_tokens();
        assert_eq!(
            m.messages_delta("inbox", None, Some(&delta), None, None, 10),
            Err(DeltaError::Expired)
        );
    }
}
