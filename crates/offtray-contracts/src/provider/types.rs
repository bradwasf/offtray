use std::fmt;

use bytes::Bytes;
use serde::{Deserialize, Serialize};

use crate::domain::{EmailAddress, MailboxKind, MailboxRole, SyncProgress};
use crate::errors::ErrorCategory;
use crate::ids::{Instant, validated_string};

/* -------------------------------------------------------------- descriptors */

/// A folder or label as reported by the provider.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderMailbox {
    /// Stable account-scoped key: Gmail label id, or IMAP path plus a
    /// UIDVALIDITY-independent identity chosen by the adapter.
    pub key: String,
    pub kind: MailboxKind,
    pub role: Option<MailboxRole>,
    pub name: String,
    /// Hierarchy segments, root first, decoded for display.
    pub path: Vec<String>,
    pub parent_key: Option<String>,
    pub selectable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderIdentity {
    pub key: String,
    pub name: String,
    pub address: String,
    pub is_default: bool,
    /// True only if the provider confirms mail may be sent with this From address.
    pub provider_confirmed: bool,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderMessageFlags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
}

/// RFC 5322 header values. All untrusted: they may be absent, duplicated or
/// malformed. Message-ID values keep their angle brackets exactly as they
/// appear in the header.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderMessageHeaders {
    pub message_id: Option<String>,
    pub in_reply_to: Option<String>,
    pub references: Vec<String>,
    pub subject: String,
    /// `Date` header, when parseable and within the representable range.
    pub date: Option<Instant>,
    pub from: Vec<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub reply_to: Vec<EmailAddress>,
    /// `List-Id` (RFC 2919), bounded by [`header_signal`].
    #[serde(default)]
    pub list_id: Option<String>,
    /// `List-Unsubscribe` (RFC 2369) is present (Graph: `unsubscribeEnabled`).
    #[serde(default)]
    pub list_unsubscribe: bool,
    /// `List-Post` (RFC 2369) is present and not `NO`.
    #[serde(default)]
    pub list_post: bool,
    /// `Precedence`, bounded by [`header_signal`].
    #[serde(default)]
    pub precedence: Option<String>,
    /// `Auto-Submitted` (RFC 3834), bounded by [`header_signal`].
    #[serde(default)]
    pub auto_submitted: Option<String>,
}

/// Longest kept header signal value, in bytes.
pub const HEADER_SIGNAL_MAX: usize = 256;

/// The header fields that carry the topic signals (ADR 0025), as adapters
/// request them.
pub const SIGNAL_HEADERS: [&str; 5] = [
    "List-Id",
    "List-Unsubscribe",
    "List-Post",
    "Precedence",
    "Auto-Submitted",
];

/// A header signal value made safe to keep: control characters replaced by
/// spaces, trimmed, cut to [`HEADER_SIGNAL_MAX`] bytes on a character
/// boundary. `None` when nothing is left.
pub fn header_signal(raw: &str) -> Option<String> {
    let mut out = String::new();
    for c in raw.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if out.len() + c.len_utf8() > HEADER_SIGNAL_MAX {
            break;
        }
        out.push(c);
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

/// RFC 2369: `List-Post: NO` means posting is not allowed (an announcement
/// list); any other present value is a postable list.
pub fn list_post_allows(raw: &str) -> bool {
    let value = raw.trim();
    // `NO` may carry a comment: `NO (posting not allowed on this list)`.
    let first = value
        .split(|c: char| c.is_whitespace() || c == '(')
        .next()
        .unwrap_or_default();
    !value.is_empty() && !first.eq_ignore_ascii_case("no")
}

impl ProviderMessageHeaders {
    /// Record one header field if it is a topic signal (name compared
    /// ignoring case). The first occurrence of a field wins. Returns true
    /// when `name` is a signal header.
    pub fn apply_signal(&mut self, name: &str, value: &str) -> bool {
        let name = name.trim();
        if name.eq_ignore_ascii_case("list-id") {
            if self.list_id.is_none() {
                self.list_id = header_signal(value);
            }
        } else if name.eq_ignore_ascii_case("list-unsubscribe") {
            self.list_unsubscribe |= !value.trim().is_empty();
        } else if name.eq_ignore_ascii_case("list-post") {
            self.list_post |= list_post_allows(value);
        } else if name.eq_ignore_ascii_case("precedence") {
            if self.precedence.is_none() {
                self.precedence = header_signal(value);
            }
        } else if name.eq_ignore_ascii_case("auto-submitted") {
            if self.auto_submitted.is_none() {
                self.auto_submitted = header_signal(value);
            }
        } else {
            return false;
        }
        true
    }
}

/// Message metadata as reported by the provider. For `folders` providers each
/// copy of a message in a folder is its own `ProviderMessage` with exactly one
/// mailbox key (identity = folder + UIDVALIDITY + UID). For `labels` providers
/// one message carries every label it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ProviderMessage {
    /// Stable account-scoped key of this message (or this folder copy).
    pub key: String,
    /// Provider-native thread key, when `capabilities.native_threads`.
    pub thread_key: Option<String>,
    pub mailbox_keys: Vec<String>,
    pub flags: ProviderMessageFlags,
    /// Provider receive time (INTERNALDATE).
    pub received_at: Instant,
    pub size_bytes: u64,
    pub headers: ProviderMessageHeaders,
    /// Provider-supplied preview text, if any. The engine derives its own from
    /// the body otherwise.
    pub snippet: Option<String>,
    /// Hint from provider structure metadata; the parsed body is authoritative.
    pub has_attachments: Option<bool>,
}

/* --------------------------------------------------------------------- sync */

/// One change reported by [`ProviderAdapter::sync`](super::ProviderAdapter::sync).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum SyncChange {
    MailboxUpsert {
        mailbox: ProviderMailbox,
    },
    /// For a label: the label is dropped from every message.
    MailboxRemove {
        mailbox_key: String,
    },
    /// Full current metadata of a message: create it or replace flags and
    /// mailbox membership.
    MessageUpsert {
        message: Box<ProviderMessage>,
    },
    /// Flags changed; membership untouched.
    MessageFlags {
        key: String,
        flags: ProviderMessageFlags,
    },
    /// Label membership delta (labels providers).
    MessageMailboxes {
        key: String,
        add: Vec<String>,
        remove: Vec<String>,
    },
    /// The message (or this folder copy) no longer exists at the provider.
    MessageRemove {
        key: String,
    },
    /// A folder's identity was reset (IMAP UIDVALIDITY change). Every message
    /// key previously reported for this mailbox is invalid. The engine drops
    /// those locations, keeps app-local data (drafts, pins, snoozes, pending
    /// mutations), and the adapter follows with fresh upserts.
    MailboxReset {
        mailbox_key: String,
    },
}

/// Arguments of one [`ProviderAdapter::sync`](super::ProviderAdapter::sync) call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRequest {
    /// `None` for the first sync (or after `invalid_cursor`). Otherwise the
    /// cursor of the last committed batch.
    pub cursor: Option<String>,
    /// Initial sync fetches messages newer than this. `None` means everything.
    pub since: Option<Instant>,
    /// Upper bound of changes per batch; adapters may return fewer.
    pub batch_size: usize,
}

/// One pull of changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncBatch {
    pub changes: Vec<SyncChange>,
    /// Opaque adapter state to persist **atomically** with this batch's
    /// changes. Passing it back resumes after this batch, including mid
    /// initial sync.
    pub cursor: String,
    /// Initial-sync progress, when the adapter can estimate it.
    pub progress: Option<SyncProgress>,
    /// True when the adapter already knows more changes are waiting: the
    /// engine commits this batch and calls `sync` again at once with
    /// `cursor`. False means "caught up as of this cursor".
    pub more: bool,
}

/* ---------------------------------------------------------------- mutations */

/// A flag a mutation may set or clear.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutableFlag {
    Seen,
    Flagged,
}

/// One provider operation over account-scoped message keys.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ProviderMutation {
    SetFlags {
        keys: Vec<String>,
        add: Vec<MutableFlag>,
        remove: Vec<MutableFlag>,
    },
    /// Leave the inbox, keep the mail (Gmail: remove INBOX; IMAP: move to the
    /// archive folder). Labels providers have no archive mailbox: archived
    /// means "no inbox label".
    Archive {
        keys: Vec<String>,
    },
    /// Return to the inbox from archive, trash or junk.
    RestoreToInbox {
        keys: Vec<String>,
    },
    Trash {
        keys: Vec<String>,
    },
    Spam {
        keys: Vec<String>,
    },
    Move {
        keys: Vec<String>,
        to_mailbox_key: String,
    },
    AddMailbox {
        keys: Vec<String>,
        mailbox_key: String,
    },
    /// On a folders provider this is `unsupported`: removing a folder copy
    /// would be an expunge.
    RemoveMailbox {
        keys: Vec<String>,
        mailbox_key: String,
    },
}

impl ProviderMutation {
    /// The message keys this mutation targets.
    pub fn keys(&self) -> &[String] {
        match self {
            Self::SetFlags { keys, .. }
            | Self::Archive { keys }
            | Self::RestoreToInbox { keys }
            | Self::Trash { keys }
            | Self::Spam { keys }
            | Self::Move { keys, .. }
            | Self::AddMailbox { keys, .. }
            | Self::RemoveMailbox { keys, .. } => keys,
        }
    }
}

/// Category and display-safe message of a per-item or send failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutcomeError {
    pub category: ErrorCategory,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationItemStatus {
    /// The provider performed it.
    Applied,
    /// Already in the requested state.
    Noop,
    /// The message is gone; the engine reconciles.
    NotFound,
    /// See `error`.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MutationItemOutcome {
    pub key: String,
    pub status: MutationItemStatus,
    /// New key when the operation re-keyed the message (IMAP MOVE/COPY to another folder).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_key: Option<String>,
    /// Mailbox the message now lives in, when it moved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_mailbox_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<OutcomeError>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MutationOutcome {
    pub items: Vec<MutationItemOutcome>,
}

/* ------------------------------------------------------------ drafts & send */

/// Store a provider draft. Requires `capabilities.server_drafts`.
#[derive(Clone, PartialEq, Eq)]
pub struct SaveDraftRequest {
    /// Complete RFC 5322 message built by the engine.
    pub raw: Bytes,
    /// Key of the provider draft being replaced, if any.
    pub replace_key: Option<String>,
}

impl fmt::Debug for SaveDraftRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SaveDraftRequest")
            .field("raw", &format_args!("<{} bytes>", self.raw.len()))
            .field("replace_key", &self.replace_key)
            .finish()
    }
}

/// Result of [`ProviderAdapter::save_draft`](super::ProviderAdapter::save_draft).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedDraft {
    pub key: String,
}

/// SMTP-style envelope of a send.
#[derive(Clone, PartialEq, Eq)]
pub struct Envelope {
    pub from: String,
    pub to: Vec<String>,
}

impl fmt::Debug for Envelope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Envelope")
            .field("from", &"<redacted>")
            .field("to", &format_args!("<{} recipients>", self.to.len()))
            .finish()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct SendRequest {
    /// Complete RFC 5322 message built by the engine. Bcc header already removed.
    pub raw: Bytes,
    pub envelope: Envelope,
    /// Identity key the owner selected; adapters must reject one they cannot send as.
    pub identity_key: String,
    /// Provider draft to remove once the send is accepted.
    pub draft_key: Option<String>,
    /// Message-ID header of `raw`, for reconciling an ambiguous send against
    /// the Sent mailbox.
    pub message_id: String,
}

impl fmt::Debug for SendRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendRequest")
            .field("raw", &format_args!("<{} bytes>", self.raw.len()))
            .field("envelope", &self.envelope)
            .field("identity_key", &self.identity_key)
            .field("draft_key", &self.draft_key)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SendStatus {
    /// The provider took responsibility for delivery.
    Accepted,
    /// Definitely not sent; `error` explains.
    Rejected,
    /// The connection failed after the message may have been accepted. The
    /// engine must NOT retry automatically.
    Unknown,
}

/// How the Sent copy came to exist, so the engine never appends a duplicate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SentCopy {
    Provider,
    Appended,
    None,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendOutcome {
    pub status: SendStatus,
    pub sent_copy: SentCopy,
    /// Envelope recipients the provider refused while accepting the rest.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejected_recipients: Vec<String>,
    /// Set for `rejected` and `unknown`. A refused identity is returned as
    /// `rejected`, not as an error.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<OutcomeError>,
}

/// Result of [`ProviderAdapter::wait_for_changes`](super::ProviderAdapter::wait_for_changes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeWait {
    /// The provider signalled a change: run an incremental sync. An adapter
    /// also reports this once when its push channel has just been opened or
    /// reopened, because it cannot rule out changes from before it listened.
    Changed,
    /// The wait ended without a signal (for example the IMAP IDLE refresh
    /// interval elapsed). The engine may wait again; a sync is optional.
    Quiet,
    /// This adapter cannot wait for changes (no push). The engine polls on
    /// its own schedule and does not call `wait_for_changes` again.
    Unsupported,
}

/* ------------------------------------------------------------------ secrets */

/// JSON that may contain secrets (credentials, OAuth state). Its `Debug`
/// output is redacted; reach the value through [`SecretJson::expose`] only
/// where it is needed.
#[derive(Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretJson(serde_json::Value);

impl SecretJson {
    pub const fn new(value: serde_json::Value) -> Self {
        Self(value)
    }

    pub const fn expose(&self) -> &serde_json::Value {
        &self.0
    }

    pub fn into_inner(self) -> serde_json::Value {
        self.0
    }
}

impl From<serde_json::Value> for SecretJson {
    fn from(value: serde_json::Value) -> Self {
        Self(value)
    }
}

impl fmt::Debug for SecretJson {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretJson(<redacted>)")
    }
}

fn is_secret_key(value: &str) -> bool {
    let b = value.as_bytes();
    let first_ok = b
        .first()
        .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    first_ok
        && b.len() <= 128
        && b.iter().all(|&c| {
            c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'/' | b'-')
        })
}

validated_string!(
    /// Name under which a secret is stored (`^[a-z0-9][a-z0-9._/-]{0,127}$`),
    /// e.g. `account/01hx.../imap`. The name is not secret; the value is.
    SecretKey,
    is_secret_key,
    "expected 1-128 characters of a-z, 0-9, '.', '_', '/' or '-', starting with a letter or digit"
);

#[cfg(test)]
mod signal_tests {
    use super::*;

    #[test]
    fn signals_are_bounded_and_first_wins() {
        let mut h = ProviderMessageHeaders::default();
        assert!(h.apply_signal(" LIST-ID ", "<a.example.org>"));
        assert!(h.apply_signal("List-Id", "<b.example.org>"));
        assert_eq!(h.list_id.as_deref(), Some("<a.example.org>"));
        assert!(!h.apply_signal("X-List-Id", "<c.example.org>"));
        assert!(!h.apply_signal("Subject", "List-Id: spoof"));
        assert!(h.apply_signal("List-Unsubscribe", "   "));
        assert!(!h.list_unsubscribe);
        assert!(h.apply_signal("list-unsubscribe", "<https://example.org/u>"));
        assert!(h.list_unsubscribe);
        assert!(h.apply_signal("Precedence", "\u{0}\u{7}\r\n"));
        assert_eq!(h.precedence, None, "only control characters: absent");
        assert!(h.apply_signal("Precedence", "bulk\u{1b}"));
        assert_eq!(h.precedence.as_deref(), Some("bulk"));
        let huge = "é".repeat(1000);
        assert!(h.apply_signal("Auto-Submitted", &huge));
        let kept = h.auto_submitted.unwrap_or_default();
        assert!(!kept.is_empty() && kept.len() <= HEADER_SIGNAL_MAX);
        assert!(kept.chars().all(|c| c == 'é'));
    }

    #[test]
    fn list_post_no_is_not_postable() {
        assert!(list_post_allows("<mailto:dev@lists.example.org>"));
        assert!(!list_post_allows("NO"));
        assert!(!list_post_allows(" no (posting not allowed)"));
        assert!(!list_post_allows("No(comment)"));
        assert!(!list_post_allows(""));
        assert!(list_post_allows("nothing-like-no"));
        let mut h = ProviderMessageHeaders::default();
        h.apply_signal("List-Post", "NO");
        h.apply_signal("List-Post", "<mailto:x@example.org>");
        assert!(h.list_post, "any postable List-Post field counts");
    }
}
