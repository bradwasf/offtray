//! Server-sent events (`events.ts`).

use serde::{Deserialize, Serialize};

use crate::domain::{OutboxItem, SyncState};
use crate::ids::{AccountId, ConversationId};
use crate::validate::{Validate, Validator};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChangeScope {
    Conversations,
    Mailboxes,
    Accounts,
    Drafts,
    Outbox,
    Preferences,
    /// App-only folders and their rules (ADR 0025).
    Folders,
}

/// Events on `GET /api/v1/events`, discriminated by `type`. Events are hints
/// to refetch: they never carry mail content, so a missed event cannot
/// desynchronize a client.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum ServerEvent {
    Hello {
        server_version: String,
        api_version: String,
    },
    Sync {
        account_id: AccountId,
        sync: SyncState,
    },
    Changed {
        scope: ChangeScope,
        #[serde(deserialize_with = "crate::wire::nullable")]
        account_id: Option<AccountId>,
        /// Affected conversations when the set is small; `None` means "refetch the lists".
        #[serde(deserialize_with = "crate::wire::nullable")]
        conversation_ids: Option<Vec<ConversationId>>,
    },
    NewMail {
        account_id: AccountId,
        /// At least 1.
        count: u64,
    },
    Outbox {
        item: OutboxItem,
    },
    /// The session was revoked or expired; the client must stop and re-authenticate.
    SessionEnded {},
}

impl ServerEvent {
    /// The `type` tag, also used as the SSE `event:` name if the server sets one.
    pub const fn event_type(&self) -> &'static str {
        match self {
            Self::Hello { .. } => "hello",
            Self::Sync { .. } => "sync",
            Self::Changed { .. } => "changed",
            Self::NewMail { .. } => "new_mail",
            Self::Outbox { .. } => "outbox",
            Self::SessionEnded {} => "session_ended",
        }
    }
}

crate::no_bounds!(ChangeScope);

impl Validate for ServerEvent {
    fn validate_into(&self, v: &mut Validator) {
        match self {
            Self::Sync { sync, .. } => v.child("sync", sync),
            Self::NewMail { count, .. } => v.uint("count", *count, 1, u64::MAX),
            Self::Outbox { item } => v.child("item", item),
            Self::Hello { .. } | Self::Changed { .. } | Self::SessionEnded {} => {}
        }
    }
}
