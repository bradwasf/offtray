//! Accounts, mailboxes, conversations, drafts, outbox and preferences (`domain.ts`).

use serde::{Deserialize, Serialize};

use crate::capabilities::{ProviderCapabilities, ProviderKind, TlsInfo};
use crate::errors::ErrorCategory;
use crate::folders::Topic;
use crate::ids::{
    AccountId, AttachmentId, ConversationId, DraftId, FolderId, IdentityId, Instant, MailboxId,
    MessageId, OutboxId,
};
use crate::validate::{Validate, Validator};

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EmailAddress {
    /// Display name exactly as received (at most 998 characters). Untrusted:
    /// never use it to decide who sent a message.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub name: Option<String>,
    /// The actual mailbox address (at most 320 characters). Always shown
    /// alongside the display name.
    pub address: String,
}

/* ------------------------------------------------------------------ accounts */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncPhase {
    Idle,
    Initial,
    Incremental,
    Backoff,
    AuthRequired,
    Error,
    Paused,
}

/// Initial-sync progress. Also used by provider sync batches.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncProgress {
    pub done: u64,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub total: Option<u64>,
}

/// How much history is held locally.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncCoverage {
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub oldest_synced_at: Option<Instant>,
    pub complete: bool,
    pub message_count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SyncState {
    pub phase: SyncPhase,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub last_success_at: Option<Instant>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub last_attempt_at: Option<Instant>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub next_retry_at: Option<Instant>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub error_category: Option<ErrorCategory>,
    /// Redacted, display-safe description. Never raw provider output.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub error_message: Option<String>,
    pub pending_mutations: u64,
    pub failed_mutations: u64,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub progress: Option<SyncProgress>,
    pub coverage: SyncCoverage,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub tls: Option<TlsInfo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Identity {
    pub id: IdentityId,
    pub account_id: AccountId,
    /// At most 256 characters.
    pub name: String,
    /// At most 320 characters.
    pub address: String,
    pub is_default: bool,
    /// True only when the provider confirmed this address may be used as From.
    pub provider_confirmed: bool,
    /// At most 10 000 characters.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub signature_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Account {
    pub id: AccountId,
    pub provider: ProviderKind,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub preset_id: Option<String>,
    /// At most 128 characters.
    pub display_name: String,
    /// At most 320 characters.
    pub email_address: String,
    /// Index into the account colour ramp of the design tokens (0-7).
    pub color_index: u8,
    pub capabilities: ProviderCapabilities,
    pub identities: Vec<Identity>,
    pub sync: SyncState,
    pub created_at: Instant,
}

/* ----------------------------------------------------------------- mailboxes */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailboxRole {
    Inbox,
    Archive,
    Drafts,
    Sent,
    Trash,
    Junk,
    All,
    Starred,
    Important,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailboxKind {
    Folder,
    Label,
}

/// A provider folder (exclusive membership) or label (many-to-many membership).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Mailbox {
    pub id: MailboxId,
    pub account_id: AccountId,
    pub kind: MailboxKind,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub role: Option<MailboxRole>,
    /// At most 512 characters.
    pub name: String,
    /// Hierarchy segments, root first, already decoded for display (each at most 512 characters).
    pub path: Vec<String>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub parent_id: Option<MailboxId>,
    pub selectable: bool,
    pub unread_count: u64,
    pub total_count: u64,
}

/* ------------------------------------------------------- conversations/mail */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    High,
    Normal,
    Low,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationSummary {
    pub id: ConversationId,
    pub account_id: AccountId,
    pub subject: String,
    pub snippet: String,
    /// Distinct senders, most recent last.
    pub participants: Vec<EmailAddress>,
    pub last_message_at: Instant,
    /// At least 1.
    pub message_count: u64,
    pub unread_count: u64,
    pub draft_count: u64,
    pub has_attachments: bool,
    /// Provider-backed flag (Gmail STARRED, IMAP \Flagged).
    pub starred: bool,
    /// App-only metadata: converges across this server's devices, invisible to other mail clients.
    pub pinned: bool,
    /// App-only metadata.
    pub priority: Priority,
    /// App-only snooze. `None` when not snoozed.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub snoozed_until: Option<Instant>,
    /// App-only folder (ADR 0025). `None` when the conversation is in no folder.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub folder_id: Option<FolderId>,
    /// Roles of the mailboxes holding at least one message of the conversation.
    pub roles: Vec<MailboxRole>,
    pub mailbox_ids: Vec<MailboxId>,
    /// True while a mutation for this conversation is queued or in flight.
    pub pending: bool,
    /// True when the last mutation failed and needs attention.
    pub failed: bool,
}

/// Only inert formats can be previewed. Everything else is download-only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentPreview {
    None,
    Image,
    Pdf,
    Text,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AttachmentMeta {
    pub id: AttachmentId,
    pub message_id: MessageId,
    /// Sanitized for display and download: no path separators or control
    /// characters. At most 255 characters.
    pub filename: String,
    /// At most 255 characters.
    pub mime_type: String,
    pub size_bytes: u64,
    pub inline: bool,
    pub preview: AttachmentPreview,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyState {
    Pending,
    Ready,
    TooLarge,
    Error,
}

#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageSummary {
    pub id: MessageId,
    pub account_id: AccountId,
    pub conversation_id: ConversationId,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub from: Option<EmailAddress>,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub reply_to: Vec<EmailAddress>,
    /// Receiving alias when it can be established reliably (Delivered-To and similar).
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub delivered_to: Option<String>,
    pub subject: String,
    pub snippet: String,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub sent_at: Option<Instant>,
    pub received_at: Instant,
    pub unread: bool,
    pub starred: bool,
    pub answered: bool,
    pub is_draft: bool,
    pub has_attachments: bool,
    pub size_bytes: u64,
    pub mailbox_ids: Vec<MailboxId>,
    pub attachments: Vec<AttachmentMeta>,
    pub body_state: BodyState,
    /// Detected locally from headers when first stored (ADR 0025). `None`:
    /// none, or stored before detection existed.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub topic: Option<Topic>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ConversationDetail {
    pub conversation: ConversationSummary,
    /// Oldest first.
    pub messages: Vec<MessageSummary>,
}

/// A message body prepared for display. `html` has been sanitized on the
/// server with a restrictive allowlist and must still only ever be rendered
/// inside the sandboxed, script-less, CSP-restricted reader frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MessageBody {
    pub message_id: MessageId,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub html: Option<String>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub text: Option<String>,
    /// Remote images referenced by the original message that were blocked.
    pub blocked_remote_images: u64,
    pub remote_images_loaded: bool,
    /// True when the body exceeded size limits and was cut.
    pub truncated: bool,
    /// Set when the message cannot be displayed safely (`html` is `None`,
    /// `text` is a plain-text fallback; the source can be downloaded).
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub notice: Option<BodyNotice>,
}

/// Why a body is shown as a fallback.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BodyNotice {
    /// Too expensive to process: the work budget was exceeded once and is
    /// never spent on this message again.
    TooExpensive,
}

/* ---------------------------------------------------------------- composing */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftKind {
    New,
    Reply,
    ReplyAll,
    Forward,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftAttachment {
    pub id: AttachmentId,
    /// At most 255 characters.
    pub filename: String,
    /// At most 255 characters.
    pub mime_type: String,
    pub size_bytes: u64,
}

/// Editable content of a draft.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftContent {
    pub identity_id: IdentityId,
    /// At most 500 recipients.
    pub to: Vec<EmailAddress>,
    /// At most 500 recipients.
    pub cc: Vec<EmailAddress>,
    /// At most 500 recipients.
    pub bcc: Vec<EmailAddress>,
    /// At most 998 characters.
    pub subject: String,
    /// At most 2 000 000 characters.
    pub body_text: String,
    /// Optional rich-text body (at most 4 000 000 characters). Sanitized by
    /// the server before it is stored or sent.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub body_html: Option<String>,
}

/// `DraftContent.partial()`: every field may be omitted; `bodyHtml` may also be `null`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DraftContentPatch {
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub identity_id: Option<IdentityId>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub to: Option<Vec<EmailAddress>>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub cc: Option<Vec<EmailAddress>>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub bcc: Option<Vec<EmailAddress>>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub subject: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub body_text: Option<String>,
    /// `None`: not given. `Some(None)`: explicitly `null`.
    #[allow(clippy::option_option)]
    #[serde(
        default,
        deserialize_with = "crate::wire::double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub body_html: Option<Option<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftSyncState {
    /// Only on this server.
    Local,
    /// A provider save is pending or running.
    Syncing,
    /// Also saved as a provider draft.
    Synced,
    /// The provider save failed and is retried.
    Error,
}

/// `DraftContent.extend({...})`: the content fields are repeated here
/// (flattening is incompatible with `deny_unknown_fields`); see [`Draft::content`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Draft {
    pub identity_id: IdentityId,
    pub to: Vec<EmailAddress>,
    pub cc: Vec<EmailAddress>,
    pub bcc: Vec<EmailAddress>,
    pub subject: String,
    pub body_text: String,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub body_html: Option<String>,
    pub id: DraftId,
    pub account_id: AccountId,
    pub kind: DraftKind,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub in_reply_to_message_id: Option<MessageId>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub conversation_id: Option<ConversationId>,
    /// Monotonic revision (at least 1) used for optimistic concurrency.
    pub revision: u64,
    pub attachments: Vec<DraftAttachment>,
    pub updated_at: Instant,
    pub sync_state: DraftSyncState,
    /// A provider-side edit met unsaved local edits: both versions were
    /// kept as separate drafts. Cleared when the draft is next edited.
    pub sync_conflict: bool,
}

impl Draft {
    /// The editable part of the draft.
    pub fn content(&self) -> DraftContent {
        DraftContent {
            identity_id: self.identity_id.clone(),
            to: self.to.clone(),
            cc: self.cc.clone(),
            bcc: self.bcc.clone(),
            subject: self.subject.clone(),
            body_text: self.body_text.clone(),
            body_html: self.body_html.clone(),
        }
    }

    /// Replace the editable part of the draft.
    pub fn set_content(&mut self, content: DraftContent) {
        self.identity_id = content.identity_id;
        self.to = content.to;
        self.cc = content.cc;
        self.bcc = content.bcc;
        self.subject = content.subject;
        self.body_text = content.body_text;
        self.body_html = content.body_html;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxStatus {
    /// Inside the Undo Send window: not yet handed to the provider, cancellable.
    UndoWindow,
    Scheduled,
    Sending,
    Sent,
    Failed,
    /// The provider may have accepted the message. Never retried automatically.
    Unknown,
    Cancelled,
}

/// An owner decision an outbox item waits for (see `OutboxItem::actions`).
/// Sends are never retried automatically.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutboxAction {
    /// An `unknown` send did go out: finalise as sent, discard the draft.
    MarkSent,
    /// Return the draft to Drafts (an `unknown` send or a held one).
    RestoreDraft,
    /// Send a held scheduled send now.
    SendNow,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OutboxItem {
    pub id: OutboxId,
    pub account_id: AccountId,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub draft_id: Option<DraftId>,
    pub status: OutboxStatus,
    pub subject: String,
    pub recipient_count: u64,
    /// When the message is due to be handed to the provider.
    pub send_at: Instant,
    pub created_at: Instant,
    pub updated_at: Instant,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub error_category: Option<ErrorCategory>,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub error_message: Option<String>,
    /// Owner decisions this item waits for (usually none): `unknown` sends
    /// offer `MarkSent`/`RestoreDraft`, held scheduled sends
    /// `SendNow`/`RestoreDraft`.
    pub actions: Vec<OutboxAction>,
}

/* -------------------------------------------------------------- preferences */

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    System,
    Dark,
    Oled,
    Light,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Comfortable,
    Compact,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Accent {
    Indigo,
    Blue,
    Teal,
    Green,
    Amber,
    Rose,
    Graphite,
}

/// Remote images are never loaded automatically; `ask` offers a per-message button.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteImages {
    Never,
    Ask,
}

/// After Done/trash in the reader: open the next conversation or return to the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AfterTriage {
    Next,
    List,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SnoozePreferences {
    /// 0-23.
    pub morning_hour: u8,
    /// 0-23.
    pub evening_hour: u8,
    /// 0-6.
    pub weekend_day: u8,
    /// 0-6.
    pub week_start_day: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QuietHours {
    /// 0-23.
    pub start: u8,
    /// 0-23.
    pub end: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NotificationPreferences {
    pub enabled: bool,
    /// Off by default: notifications say "New email" without sender or subject.
    pub show_sender: bool,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub quiet_hours: Option<QuietHours>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Preferences {
    pub theme: Theme,
    pub density: Density,
    pub accent: Accent,
    /// IANA timezone used for snooze presets and scheduled-send display (at most 64 characters).
    pub timezone: String,
    /// 0-60.
    pub undo_send_seconds: u8,
    pub remote_images: RemoteImages,
    pub mark_read_on_open: bool,
    pub after_triage: AfterTriage,
    pub snooze: SnoozePreferences,
    pub notifications: NotificationPreferences,
    pub update_checks: bool,
}

/// The TypeScript `DEFAULT_PREFERENCES`.
pub fn default_preferences() -> Preferences {
    Preferences {
        theme: Theme::System,
        density: Density::Comfortable,
        accent: Accent::Indigo,
        timezone: "UTC".to_owned(),
        undo_send_seconds: 10,
        remote_images: RemoteImages::Ask,
        mark_read_on_open: true,
        after_triage: AfterTriage::Next,
        snooze: SnoozePreferences {
            morning_hour: 8,
            evening_hour: 18,
            weekend_day: 6,
            week_start_day: 1,
        },
        notifications: NotificationPreferences {
            enabled: false,
            show_sender: false,
            quiet_hours: None,
        },
        update_checks: false,
    }
}

impl Default for Preferences {
    fn default() -> Self {
        default_preferences()
    }
}

/// `Preferences.partial()`, the body of `PATCH /preferences`. Shallow: a
/// present `snooze` or `notifications` object replaces the whole object.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PreferencesPatch {
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub theme: Option<Theme>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub density: Option<Density>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub accent: Option<Accent>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub timezone: Option<String>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub undo_send_seconds: Option<u8>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub remote_images: Option<RemoteImages>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub mark_read_on_open: Option<bool>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub after_triage: Option<AfterTriage>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub snooze: Option<SnoozePreferences>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub notifications: Option<NotificationPreferences>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub update_checks: Option<bool>,
}

impl Preferences {
    /// Apply a validated patch.
    pub fn apply(&mut self, patch: PreferencesPatch) {
        let PreferencesPatch {
            theme,
            density,
            accent,
            timezone,
            undo_send_seconds,
            remote_images,
            mark_read_on_open,
            after_triage,
            snooze,
            notifications,
            update_checks,
        } = patch;
        if let Some(x) = theme {
            self.theme = x;
        }
        if let Some(x) = density {
            self.density = x;
        }
        if let Some(x) = accent {
            self.accent = x;
        }
        if let Some(x) = timezone {
            self.timezone = x;
        }
        if let Some(x) = undo_send_seconds {
            self.undo_send_seconds = x;
        }
        if let Some(x) = remote_images {
            self.remote_images = x;
        }
        if let Some(x) = mark_read_on_open {
            self.mark_read_on_open = x;
        }
        if let Some(x) = after_triage {
            self.after_triage = x;
        }
        if let Some(x) = snooze {
            self.snooze = x;
        }
        if let Some(x) = notifications {
            self.notifications = x;
        }
        if let Some(x) = update_checks {
            self.update_checks = x;
        }
    }
}

/* --------------------------------------------------------------- validation */

crate::no_bounds!(
    SyncPhase,
    MailboxRole,
    MailboxKind,
    Priority,
    AttachmentPreview,
    BodyState,
    DraftKind,
    DraftSyncState,
    OutboxStatus,
    Theme,
    Density,
    Accent,
    RemoteImages,
    AfterTriage,
    SyncCoverage,
    SyncProgress,
    OutboxItem,
    OutboxAction,
    BodyNotice,
);

impl Validate for EmailAddress {
    fn validate_into(&self, v: &mut Validator) {
        v.opt_str_len("name", self.name.as_deref(), 0, 998);
        v.str_len("address", &self.address, 0, 320);
    }
}

impl Validate for SyncState {
    fn validate_into(&self, v: &mut Validator) {
        v.uint("pendingMutations", self.pending_mutations, 0, u64::MAX);
        v.uint("failedMutations", self.failed_mutations, 0, u64::MAX);
        if let Some(p) = &self.progress {
            v.at("progress", |v| {
                v.uint("done", p.done, 0, u64::MAX);
                if let Some(total) = p.total {
                    v.uint("total", total, 0, u64::MAX);
                }
            });
        }
        v.at("coverage", |v| {
            v.uint("messageCount", self.coverage.message_count, 0, u64::MAX);
        });
    }
}

impl Validate for Identity {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("name", &self.name, 0, 256);
        v.str_len("address", &self.address, 0, 320);
        v.opt_str_len("signatureText", self.signature_text.as_deref(), 0, 10_000);
    }
}

impl Validate for Account {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("displayName", &self.display_name, 0, 128);
        v.str_len("emailAddress", &self.email_address, 0, 320);
        v.uint("colorIndex", u64::from(self.color_index), 0, 7);
        v.child("identities", &self.identities);
        v.child("sync", &self.sync);
    }
}

impl Validate for Mailbox {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("name", &self.name, 0, 512);
        v.each_str_len("path", &self.path, 0, 512);
        v.uint("unreadCount", self.unread_count, 0, u64::MAX);
        v.uint("totalCount", self.total_count, 0, u64::MAX);
    }
}

impl Validate for ConversationSummary {
    fn validate_into(&self, v: &mut Validator) {
        v.child("participants", &self.participants);
        v.uint("messageCount", self.message_count, 1, u64::MAX);
        v.uint("unreadCount", self.unread_count, 0, u64::MAX);
        v.uint("draftCount", self.draft_count, 0, u64::MAX);
    }
}

impl Validate for AttachmentMeta {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("filename", &self.filename, 0, 255);
        v.str_len("mimeType", &self.mime_type, 0, 255);
        v.uint("sizeBytes", self.size_bytes, 0, u64::MAX);
    }
}

impl Validate for MessageSummary {
    fn validate_into(&self, v: &mut Validator) {
        v.child("from", &self.from);
        v.child("to", &self.to);
        v.child("cc", &self.cc);
        v.child("bcc", &self.bcc);
        v.child("replyTo", &self.reply_to);
        v.uint("sizeBytes", self.size_bytes, 0, u64::MAX);
        v.child("attachments", &self.attachments);
    }
}

impl Validate for ConversationDetail {
    fn validate_into(&self, v: &mut Validator) {
        v.child("conversation", &self.conversation);
        v.child("messages", &self.messages);
    }
}

impl Validate for MessageBody {
    fn validate_into(&self, v: &mut Validator) {
        v.uint(
            "blockedRemoteImages",
            self.blocked_remote_images,
            0,
            u64::MAX,
        );
    }
}

impl Validate for DraftAttachment {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("filename", &self.filename, 0, 255);
        v.str_len("mimeType", &self.mime_type, 0, 255);
        v.uint("sizeBytes", self.size_bytes, 0, u64::MAX);
    }
}

fn validate_recipients(v: &mut Validator, field: &'static str, list: &[EmailAddress]) {
    v.max_items(field, list.len(), 500);
    v.at(field, |v| {
        for (i, a) in list.iter().enumerate() {
            v.at(i, |v| a.validate_into(v));
        }
    });
}

fn validate_content_fields(
    v: &mut Validator,
    to: Option<&[EmailAddress]>,
    cc: Option<&[EmailAddress]>,
    bcc: Option<&[EmailAddress]>,
    subject: Option<&str>,
    body_text: Option<&str>,
    body_html: Option<&str>,
) {
    if let Some(to) = to {
        validate_recipients(v, "to", to);
    }
    if let Some(cc) = cc {
        validate_recipients(v, "cc", cc);
    }
    if let Some(bcc) = bcc {
        validate_recipients(v, "bcc", bcc);
    }
    v.opt_str_len("subject", subject, 0, 998);
    v.opt_str_len("bodyText", body_text, 0, 2_000_000);
    v.opt_str_len("bodyHtml", body_html, 0, 4_000_000);
}

impl Validate for DraftContent {
    fn validate_into(&self, v: &mut Validator) {
        validate_content_fields(
            v,
            Some(&self.to),
            Some(&self.cc),
            Some(&self.bcc),
            Some(&self.subject),
            Some(&self.body_text),
            self.body_html.as_deref(),
        );
    }
}

impl Validate for DraftContentPatch {
    fn validate_into(&self, v: &mut Validator) {
        validate_content_fields(
            v,
            self.to.as_deref(),
            self.cc.as_deref(),
            self.bcc.as_deref(),
            self.subject.as_deref(),
            self.body_text.as_deref(),
            self.body_html.as_ref().and_then(Option::as_deref),
        );
    }
}

impl Validate for Draft {
    fn validate_into(&self, v: &mut Validator) {
        validate_content_fields(
            v,
            Some(&self.to),
            Some(&self.cc),
            Some(&self.bcc),
            Some(&self.subject),
            Some(&self.body_text),
            self.body_html.as_deref(),
        );
        v.uint("revision", self.revision, 1, u64::MAX);
        v.child("attachments", &self.attachments);
    }
}

impl Validate for SnoozePreferences {
    fn validate_into(&self, v: &mut Validator) {
        v.uint("morningHour", u64::from(self.morning_hour), 0, 23);
        v.uint("eveningHour", u64::from(self.evening_hour), 0, 23);
        v.uint("weekendDay", u64::from(self.weekend_day), 0, 6);
        v.uint("weekStartDay", u64::from(self.week_start_day), 0, 6);
    }
}

impl Validate for QuietHours {
    fn validate_into(&self, v: &mut Validator) {
        v.uint("start", u64::from(self.start), 0, 23);
        v.uint("end", u64::from(self.end), 0, 23);
    }
}

impl Validate for NotificationPreferences {
    fn validate_into(&self, v: &mut Validator) {
        v.child("quietHours", &self.quiet_hours);
    }
}

impl Validate for Preferences {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("timezone", &self.timezone, 0, 64);
        v.uint("undoSendSeconds", u64::from(self.undo_send_seconds), 0, 60);
        v.child("snooze", &self.snooze);
        v.child("notifications", &self.notifications);
    }
}

impl Validate for PreferencesPatch {
    fn validate_into(&self, v: &mut Validator) {
        v.opt_str_len("timezone", self.timezone.as_deref(), 0, 64);
        if let Some(secs) = self.undo_send_seconds {
            v.uint("undoSendSeconds", u64::from(secs), 0, 60);
        }
        v.child("snooze", &self.snooze);
        v.child("notifications", &self.notifications);
    }
}
