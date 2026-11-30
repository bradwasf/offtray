//! Outgoing mail: recipient validation, MIME construction, reply drafts and
//! compose warnings.

mod address;
mod build;
mod reply;
mod subject;
mod warnings;

pub use address::{
    AddressField, AddressIssue, AddressIssueCode, AddressWarning, RecipientLimits,
    RecipientValidation, check_address, clean_outgoing_name, normalize_domain, parse_address_input,
    validate_recipients,
};
pub use build::{
    BuildLimits, BuildMimeInput, BuildPurpose, BuiltMessage, MessageIdChoice, OutgoingAttachment,
    OutgoingIdentity, build_mime_message,
};
pub use reply::{
    ReplyAttachmentRef, ReplyDraft, ReplyIdentity, ReplyKind, ReplyOptions, ReplySource,
    build_reply_draft, choose_reply_identity, reply_attachment_refs,
};
pub use subject::{base_subject, forward_subject, reply_subject};
pub use warnings::{ComposeWarning, ComposeWarningInput, ComposeWarningOptions, compose_warnings};

/// Why a message could not be built. `field` names the rejected input
/// (`subject`, `to[3]`, ...), never its value.
#[derive(Debug, Clone, PartialEq, Eq, Hash, thiserror::Error)]
pub enum ComposeError {
    #[error("header value contains a line break, NUL or control character ({field})")]
    HeaderInjection { field: String },
    #[error("invalid recipient address ({field})")]
    InvalidAddress { field: String },
    #[error("invalid sender identity")]
    InvalidIdentity,
    #[error("invalid message id ({field})")]
    InvalidMessageId { field: String },
    #[error("invalid attachment ({field})")]
    InvalidAttachment { field: String },
    #[error("no recipients")]
    NoRecipients,
    #[error("too many recipients")]
    TooManyRecipients,
    #[error("the message or one of its fields is too large")]
    TooLarge { field: Option<String> },
    #[error("the message could not be built")]
    BuildFailed,
}

impl ComposeError {
    /// Stable machine-readable code.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::HeaderInjection { .. } => "header_injection",
            Self::InvalidAddress { .. } => "invalid_address",
            Self::InvalidIdentity => "invalid_identity",
            Self::InvalidMessageId { .. } => "invalid_message_id",
            Self::InvalidAttachment { .. } => "invalid_attachment",
            Self::NoRecipients => "no_recipients",
            Self::TooManyRecipients => "too_many_recipients",
            Self::TooLarge { .. } => "too_large",
            Self::BuildFailed => "build_failed",
        }
    }

    /// The rejected input field, when one is known.
    pub fn field(&self) -> Option<&str> {
        match self {
            Self::HeaderInjection { field }
            | Self::InvalidAddress { field }
            | Self::InvalidMessageId { field }
            | Self::InvalidAttachment { field } => Some(field),
            Self::TooLarge { field } => field.as_deref(),
            Self::InvalidIdentity => Some("from"),
            Self::NoRecipients | Self::TooManyRecipients | Self::BuildFailed => None,
        }
    }
}
