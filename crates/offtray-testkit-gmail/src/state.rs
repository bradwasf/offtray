//! The fake mailbox: messages with label sets, labels, threads, the history
//! log, drafts, send-as addresses and the sent log. Pure data and logic; the
//! HTTP layer (`server.rs`) maps requests onto it.

use std::collections::{BTreeMap, BTreeSet};

use bytes::Bytes;

use crate::mime;

/// System labels the fake knows, as Gmail names them.
pub const SYSTEM_LABELS: [&str; 14] = [
    "INBOX",
    "SENT",
    "DRAFT",
    "SPAM",
    "TRASH",
    "UNREAD",
    "STARRED",
    "IMPORTANT",
    "CHAT",
    "CATEGORY_PERSONAL",
    "CATEGORY_SOCIAL",
    "CATEGORY_PROMOTIONS",
    "CATEGORY_UPDATES",
    "CATEGORY_FORUMS",
];

/// Labels that cannot be added or removed through `modify` in the fake.
pub const PROTECTED_LABELS: [&str; 2] = ["SENT", "DRAFT"];

/// One label.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Label {
    pub id: String,
    pub name: String,
    pub system: bool,
    /// `labelShow`, `labelShowIfUnread`, `labelHide` or none.
    pub label_list_visibility: Option<String>,
    /// `show`, `hide` or none.
    pub message_list_visibility: Option<String>,
}

/// One stored message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredMessage {
    pub id: String,
    pub thread_id: String,
    pub labels: BTreeSet<String>,
    /// Epoch milliseconds.
    pub internal_date: i64,
    pub raw: Bytes,
    /// History id of the last change to this message.
    pub history_id: u64,
    /// Unfolded raw header fields.
    pub headers: Vec<(String, String)>,
}

impl StoredMessage {
    /// The Message-ID header value as written.
    pub fn message_id_header(&self) -> Option<&str> {
        mime::field(&self.headers, "message-id")
    }
}

/// What a history record describes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HistoryKind {
    Added,
    Deleted,
    LabelsAdded(Vec<String>),
    LabelsRemoved(Vec<String>),
}

impl HistoryKind {
    /// The `historyTypes` name of this kind.
    pub const fn type_name(&self) -> &'static str {
        match self {
            Self::Added => "messageAdded",
            Self::Deleted => "messageDeleted",
            Self::LabelsAdded(_) => "labelAdded",
            Self::LabelsRemoved(_) => "labelRemoved",
        }
    }
}

/// One history record (one message, one kind).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryRecord {
    pub id: u64,
    pub kind: HistoryKind,
    pub message_id: String,
    pub thread_id: String,
    /// Labels of the message right after the change.
    pub labels_after: Vec<String>,
}

/// A send-as address.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendAsEntry {
    pub send_as_email: String,
    pub display_name: String,
    pub is_primary: bool,
    pub is_default: bool,
    /// `accepted`, `pending` or none (primary).
    pub verification_status: Option<String>,
}

/// A message accepted by `messages.send`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentRecord {
    /// Gmail message id of the Sent copy.
    pub id: String,
    /// Message-ID header of the message.
    pub message_id: Option<String>,
    /// From address (lowercased).
    pub from: Option<String>,
    /// Every recipient of the To, Cc and Bcc headers (lowercased), like Gmail.
    pub to: Vec<String>,
    /// The `threadId` the client supplied, if any.
    pub requested_thread_id: Option<String>,
    /// The thread the Sent copy ended up in.
    pub thread_id: String,
    pub raw: Bytes,
}

/// A page of `messages.list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListPage {
    pub ids: Vec<(String, String)>,
    pub next_page_token: Option<String>,
    pub result_size_estimate: usize,
}

/// A page of `history.list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HistoryPage {
    pub records: Vec<HistoryRecord>,
    pub next_page_token: Option<String>,
    pub history_id: u64,
}

/// Why a mailbox operation failed (mapped to HTTP by the server).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MailboxError {
    NotFound,
    Invalid(String),
}

/// Filters of `messages.list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ListQuery {
    pub label_ids: Vec<String>,
    pub after_secs: Option<i64>,
    pub before_secs: Option<i64>,
    pub rfc822_message_id: Option<String>,
    pub include_spam_trash: bool,
}

/// The fake mailbox of one account.
#[derive(Debug, Clone)]
pub struct Mailbox {
    pub email: String,
    pub messages: BTreeMap<String, StoredMessage>,
    pub labels: BTreeMap<String, Label>,
    pub history: Vec<HistoryRecord>,
    pub history_id: u64,
    /// Smallest `startHistoryId` still served; older ones get 404.
    pub history_floor: u64,
    /// Draft id to message id.
    pub drafts: BTreeMap<String, String>,
    pub send_as: Vec<SendAsEntry>,
    pub sent: Vec<SentRecord>,
    next_message: u64,
    next_label: u64,
    next_draft: u64,
}

impl Mailbox {
    pub fn new(email: &str) -> Self {
        let mut labels = BTreeMap::new();
        for id in SYSTEM_LABELS {
            let hidden = matches!(id, "CHAT");
            labels.insert(
                id.to_owned(),
                Label {
                    id: id.to_owned(),
                    name: id.to_owned(),
                    system: true,
                    label_list_visibility: hidden.then(|| "labelHide".to_owned()),
                    message_list_visibility: hidden.then(|| "hide".to_owned()),
                },
            );
        }
        Self {
            email: email.to_owned(),
            messages: BTreeMap::new(),
            labels,
            history: Vec::new(),
            history_id: 1000,
            history_floor: 0,
            drafts: BTreeMap::new(),
            send_as: vec![SendAsEntry {
                send_as_email: email.to_owned(),
                display_name: String::new(),
                is_primary: true,
                is_default: true,
                verification_status: None,
            }],
            sent: Vec::new(),
            next_message: 0x1900_0000_0000_0000,
            next_label: 1,
            next_draft: 1,
        }
    }

    fn bump(&mut self) -> u64 {
        self.history_id += 1;
        self.history_id
    }

    fn record(&mut self, kind: HistoryKind, message: &StoredMessage) -> u64 {
        let id = self.bump();
        self.history.push(HistoryRecord {
            id,
            kind,
            message_id: message.id.clone(),
            thread_id: message.thread_id.clone(),
            labels_after: message.labels.iter().cloned().collect(),
        });
        id
    }

    /// Thread of an existing message referenced by `In-Reply-To` or
    /// `References`, like Gmail's header-based threading.
    fn thread_for(&self, headers: &[(String, String)]) -> Option<String> {
        let mut refs = Vec::new();
        for name in ["in-reply-to", "references"] {
            if let Some(v) = mime::field(headers, name) {
                refs.extend(mime::msg_ids(v));
            }
        }
        refs.iter().rev().find_map(|r| {
            self.messages
                .values()
                .find(|m| m.message_id_header() == Some(r.as_str()))
                .map(|m| m.thread_id.clone())
        })
    }

    /// Stores a new message and records `messageAdded`. Callers make sure
    /// the labels exist.
    pub fn insert(
        &mut self,
        raw: Bytes,
        labels: BTreeSet<String>,
        internal_date: i64,
        thread_id: Option<String>,
    ) -> String {
        self.next_message += 1;
        let id = format!("{:016x}", self.next_message);
        let headers = mime::header_fields(&raw);
        let thread_id = thread_id
            .filter(|t| self.messages.values().any(|m| m.thread_id == *t))
            .or_else(|| self.thread_for(&headers))
            .unwrap_or_else(|| id.clone());
        let mut message = StoredMessage {
            id: id.clone(),
            thread_id,
            labels,
            internal_date,
            raw,
            history_id: 0,
            headers,
        };
        let h = self.record(HistoryKind::Added, &message);
        message.history_id = h;
        self.messages.insert(id.clone(), message);
        id
    }

    /// Permanently removes a message (`messageDeleted`).
    pub fn remove(&mut self, id: &str) -> bool {
        let Some(message) = self.messages.remove(id) else {
            return false;
        };
        self.record(HistoryKind::Deleted, &message);
        self.drafts.retain(|_, m| m != id);
        true
    }

    /// Checks a label id for `modify`.
    pub fn check_label(&self, label: &str) -> Result<(), MailboxError> {
        if !self.labels.contains_key(label) {
            return Err(MailboxError::Invalid(format!("Invalid label: {label}")));
        }
        if PROTECTED_LABELS.contains(&label) {
            return Err(MailboxError::Invalid(format!(
                "Cannot modify system label {label}"
            )));
        }
        Ok(())
    }

    /// Adds and removes labels; records `labelAdded`/`labelRemoved` for
    /// what actually changed. `check` validates the label ids first.
    pub fn change_labels(
        &mut self,
        id: &str,
        add: &[String],
        remove: &[String],
        check: bool,
    ) -> Result<bool, MailboxError> {
        if check {
            for l in add.iter().chain(remove) {
                self.check_label(l)?;
            }
        }
        let Some(message) = self.messages.get_mut(id) else {
            return Err(MailboxError::NotFound);
        };
        let mut added = Vec::new();
        let mut removed = Vec::new();
        for l in add {
            if message.labels.insert(l.clone()) {
                added.push(l.clone());
            }
        }
        for l in remove {
            if !add.contains(l) && message.labels.remove(l) {
                removed.push(l.clone());
            }
        }
        let snapshot = message.clone();
        let mut last = None;
        if !added.is_empty() {
            last = Some(self.record(HistoryKind::LabelsAdded(added), &snapshot));
        }
        if !removed.is_empty() {
            last = Some(self.record(HistoryKind::LabelsRemoved(removed), &snapshot));
        }
        if let (Some(h), Some(m)) = (last, self.messages.get_mut(id)) {
            m.history_id = h;
        }
        Ok(last.is_some())
    }

    pub fn create_label(&mut self, name: &str) -> String {
        let id = format!("Label_{}", self.next_label);
        self.next_label += 1;
        self.labels.insert(
            id.clone(),
            Label {
                id: id.clone(),
                name: name.to_owned(),
                system: false,
                label_list_visibility: Some("labelShow".to_owned()),
                message_list_visibility: Some("show".to_owned()),
            },
        );
        id
    }

    /// Deletes a user label and drops it from every message. Gmail does not
    /// document history records for this; the fake records none.
    pub fn delete_label(&mut self, id: &str) -> bool {
        if self.labels.get(id).is_none_or(|l| l.system) {
            return false;
        }
        self.labels.remove(id);
        for m in self.messages.values_mut() {
            m.labels.remove(id);
        }
        true
    }

    pub fn rename_label(&mut self, id: &str, name: &str) -> bool {
        match self.labels.get_mut(id) {
            Some(l) if !l.system => {
                name.clone_into(&mut l.name);
                true
            }
            _ => false,
        }
    }

    /// Ids of messages whose Message-ID header equals `message_id` (angle
    /// brackets optional).
    pub fn find_by_message_id(&self, message_id: &str) -> Vec<String> {
        let wanted = message_id
            .trim()
            .trim_start_matches('<')
            .trim_end_matches('>');
        self.messages
            .values()
            .filter(|m| {
                m.message_id_header().is_some_and(|h| {
                    h.trim().trim_start_matches('<').trim_end_matches('>') == wanted
                })
            })
            .map(|m| m.id.clone())
            .collect()
    }

    /// Makes every `startHistoryId` older than the current id invalid.
    pub fn expire_history(&mut self) {
        let h = self.bump();
        self.history_floor = h;
        self.history.clear();
    }

    fn matches(m: &StoredMessage, q: &ListQuery) -> bool {
        if !q.include_spam_trash
            && q.rfc822_message_id.is_none()
            && (m.labels.contains("SPAM") || m.labels.contains("TRASH"))
        {
            return false;
        }
        if !q.label_ids.iter().all(|l| m.labels.contains(l)) {
            return false;
        }
        if q.after_secs
            .is_some_and(|s| m.internal_date <= s.saturating_mul(1000))
        {
            return false;
        }
        if q.before_secs
            .is_some_and(|s| m.internal_date >= s.saturating_mul(1000))
        {
            return false;
        }
        if let Some(id) = &q.rfc822_message_id {
            let wanted = id.trim_start_matches('<').trim_end_matches('>');
            let has = m
                .message_id_header()
                .is_some_and(|h| h.trim().trim_start_matches('<').trim_end_matches('>') == wanted);
            if !has {
                return false;
            }
        }
        true
    }

    /// `messages.list`: newest first (internal date, then id), keyset page
    /// tokens so arrivals do not shift later pages.
    pub fn list(&self, q: &ListQuery, max: usize, page_token: Option<&str>) -> ListPage {
        let mut all: Vec<&StoredMessage> = self
            .messages
            .values()
            .filter(|m| Self::matches(m, q))
            .collect();
        all.sort_by(|a, b| {
            b.internal_date
                .cmp(&a.internal_date)
                .then_with(|| b.id.cmp(&a.id))
        });
        let total = all.len();
        let after = page_token.and_then(decode_list_token);
        let start = after.map_or(0, |(date, id)| {
            all.iter()
                .position(|m| (m.internal_date, m.id.as_str()) < (date, id.as_str()))
                .unwrap_or(all.len())
        });
        let page: Vec<&StoredMessage> = all.iter().skip(start).take(max).copied().collect();
        let next = (start + page.len() < all.len())
            .then(|| {
                page.last()
                    .map(|m| encode_list_token(m.internal_date, &m.id))
            })
            .flatten();
        ListPage {
            ids: page
                .iter()
                .map(|m| (m.id.clone(), m.thread_id.clone()))
                .collect(),
            next_page_token: next,
            result_size_estimate: total,
        }
    }

    /// `history.list` after `start`.
    pub fn history_page(
        &self,
        start: u64,
        max: usize,
        types: &[String],
        label: Option<&str>,
        page_token: Option<&str>,
    ) -> Result<HistoryPage, MailboxError> {
        if start < self.history_floor {
            return Err(MailboxError::NotFound);
        }
        let after = page_token
            .and_then(|t| t.parse::<u64>().ok())
            .unwrap_or(start)
            .max(start);
        let selected: Vec<&HistoryRecord> = self
            .history
            .iter()
            .filter(|r| r.id > after)
            .filter(|r| types.is_empty() || types.iter().any(|t| t == r.kind.type_name()))
            .filter(|r| {
                label.is_none_or(|l| {
                    r.labels_after.iter().any(|x| x == l)
                        || matches!(&r.kind, HistoryKind::LabelsRemoved(ls) if ls.iter().any(|x| x == l))
                })
            })
            .collect();
        let page: Vec<HistoryRecord> = selected.iter().take(max).map(|r| (*r).clone()).collect();
        let next = (selected.len() > page.len())
            .then(|| page.last().map(|r| r.id.to_string()))
            .flatten();
        Ok(HistoryPage {
            records: page,
            next_page_token: next,
            history_id: self.history_id,
        })
    }

    /// `drafts.create`: a new message with `DRAFT`.
    pub fn create_draft(&mut self, raw: Bytes, thread_id: Option<String>, now_ms: i64) -> String {
        let message = self.insert(raw, BTreeSet::from(["DRAFT".to_owned()]), now_ms, thread_id);
        let id = format!("r{:019}", self.next_draft);
        self.next_draft += 1;
        self.drafts.insert(id.clone(), message);
        id
    }

    /// `drafts.update`: the draft gets a new message; the old one is deleted.
    pub fn update_draft(
        &mut self,
        draft_id: &str,
        raw: Bytes,
        thread_id: Option<String>,
        now_ms: i64,
    ) -> Result<String, MailboxError> {
        let old = self
            .drafts
            .get(draft_id)
            .cloned()
            .ok_or(MailboxError::NotFound)?;
        let message = self.insert(raw, BTreeSet::from(["DRAFT".to_owned()]), now_ms, thread_id);
        self.remove(&old);
        self.drafts.insert(draft_id.to_owned(), message.clone());
        Ok(message)
    }

    /// `drafts.delete`.
    pub fn delete_draft(&mut self, draft_id: &str) -> Result<(), MailboxError> {
        let message = self.drafts.remove(draft_id).ok_or(MailboxError::NotFound)?;
        self.remove(&message);
        Ok(())
    }

    /// `messages.send`: stores the Sent copy and records the envelope Gmail
    /// derives from the To, Cc and Bcc headers.
    pub fn send(&mut self, raw: Bytes, thread_id: Option<String>, now_ms: i64) -> SentRecord {
        let headers = mime::header_fields(&raw);
        let mut to = Vec::new();
        for name in ["to", "cc", "bcc"] {
            for (n, v) in &headers {
                if n.eq_ignore_ascii_case(name) {
                    to.extend(mime::addresses(v));
                }
            }
        }
        let from =
            mime::field(&headers, "from").and_then(|v| mime::addresses(v).into_iter().next());
        let message_id = mime::field(&headers, "message-id").map(str::to_owned);
        let id = self.insert(
            raw.clone(),
            BTreeSet::from(["SENT".to_owned()]),
            now_ms,
            thread_id.clone(),
        );
        let thread = self
            .messages
            .get(&id)
            .map_or_default(|m| m.thread_id.clone());
        let record = SentRecord {
            id,
            message_id,
            from,
            to,
            requested_thread_id: thread_id,
            thread_id: thread,
            raw,
        };
        self.sent.push(record.clone());
        record
    }
}

fn encode_list_token(date: i64, id: &str) -> String {
    format!("p{date}.{id}")
}

fn decode_list_token(token: &str) -> Option<(i64, String)> {
    let rest = token.strip_prefix('p')?;
    let (date, id) = rest.split_once('.')?;
    Some((date.parse().ok()?, id.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw(id: &str, extra: &str) -> Bytes {
        Bytes::from(format!(
            "Message-ID: <{id}@example.test>\r\n{extra}Subject: s\r\n\r\nbody\r\n"
        ))
    }

    #[test]
    fn list_pages_are_stable_under_arrivals() {
        let mut m = Mailbox::new("owner@example.test");
        for i in 0..5 {
            m.insert(raw(&format!("m{i}"), ""), BTreeSet::new(), 1000 * i, None);
        }
        let q = ListQuery::default();
        let p1 = m.list(&q, 2, None);
        assert_eq!(p1.ids.len(), 2);
        m.insert(raw("new", ""), BTreeSet::new(), 99_999, None);
        let p2 = m.list(&q, 2, p1.next_page_token.as_deref());
        let p3 = m.list(&q, 2, p2.next_page_token.as_deref());
        assert_eq!(p2.ids.len() + p3.ids.len(), 3);
        assert!(p3.next_page_token.is_none());
    }

    #[test]
    fn threads_by_references_and_expires_history() {
        let mut m = Mailbox::new("owner@example.test");
        let a = m.insert(raw("a", ""), BTreeSet::new(), 1, None);
        let b = m.insert(
            raw("b", "In-Reply-To: <a@example.test>\r\n"),
            BTreeSet::new(),
            2,
            None,
        );
        assert_eq!(m.messages[&a].thread_id, m.messages[&b].thread_id);
        let start = m.history_id;
        m.expire_history();
        assert_eq!(
            m.history_page(start, 10, &[], None, None),
            Err(MailboxError::NotFound)
        );
        assert!(m.history_page(m.history_id, 10, &[], None, None).is_ok());
    }
}
