//! App-only folders and routing rules (`folders.ts`, ADR 0025).
//!
//! Folders live in Offtray's store like pins and snoozes: they span every
//! account, converge across the owner's devices and are invisible to other
//! mail clients. Routing never writes to a provider.
//!
//! `FolderName` and the rule `value` are trimmed by Zod before their length
//! is checked; here [`Validate`] checks the trimmed length and the server
//! trims (and, for rule values, lowercases) before storing.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ids::{AccountId, FolderId, FolderRuleId, Instant};
use crate::validate::{Validate, Validator, utf16_len};

/// At most this many folders exist (`MAX_FOLDERS`).
pub const MAX_FOLDERS: usize = 100;
/// At most this many rules exist across every folder (`MAX_FOLDER_RULES`).
pub const MAX_FOLDER_RULES: usize = 1000;
/// `applyToExisting` files at most this many conversations per request.
pub const MAX_APPLY_TO_EXISTING: usize = 5000;
/// Longest folder name, in UTF-16 code units after trimming.
pub const FOLDER_NAME_MAX: usize = 64;
/// Longest rule value, in UTF-16 code units after trimming.
pub const FOLDER_RULE_VALUE_MAX: usize = 320;
/// Highest colour index of the account colour ramp.
pub const FOLDER_COLOR_MAX: u8 = 7;

/// A topic detected locally from a message's headers when it is first
/// stored. Never decided by a model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Topic {
    Newsletter,
    Notification,
    MailingList,
}

impl Topic {
    pub const ALL: [Self; 3] = [Self::Newsletter, Self::Notification, Self::MailingList];

    /// The wire string (also the stored value).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Newsletter => "newsletter",
            Self::Notification => "notification",
            Self::MailingList => "mailing_list",
        }
    }

    /// Parse the wire string exactly (no case folding).
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == s)
    }
}

impl fmt::Display for Topic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A folder name: 1-64 characters once trimmed. Deserializing accepts any
/// string (Zod trims first); [`Validate`] checks the trimmed length and
/// [`FolderName::trimmed`] is what the server stores.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct FolderName(pub String);

impl FolderName {
    /// The name without surrounding whitespace.
    pub fn trimmed(&self) -> &str {
        self.0.trim()
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for FolderName {
    fn from(value: &str) -> Self {
        Self(value.to_owned())
    }
}

impl From<String> for FolderName {
    fn from(value: String) -> Self {
        Self(value)
    }
}

impl Validate for FolderName {
    fn validate_into(&self, v: &mut Validator) {
        v.check_str_len(self.trimmed(), 1, FOLDER_NAME_MAX);
    }
}

/// `sender`: the first From address, exactly (lowercased). `domain`: the
/// From domain or any subdomain of it (lowercased, no `@`). `topic`: a [`Topic`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FolderRuleKind {
    Sender,
    Domain,
    Topic,
}

impl FolderRuleKind {
    pub const ALL: [Self; 3] = [Self::Sender, Self::Domain, Self::Topic];

    /// The wire string (also the stored value).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sender => "sender",
            Self::Domain => "domain",
            Self::Topic => "topic",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

/// Sends matching new inbox mail to a folder. Precedence is by
/// specificity: `sender`, then the longest matching `domain`, then `topic`;
/// an account-specific rule beats an every-account rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderRule {
    pub id: FolderRuleId,
    pub folder_id: FolderId,
    pub kind: FolderRuleKind,
    /// Normalized value: lowercased address, lowercased domain, or a [`Topic`]. 1-320 characters.
    pub value: String,
    /// The account the rule applies to; `None` for every account.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub account_id: Option<AccountId>,
    pub created_at: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Folder {
    pub id: FolderId,
    pub name: FolderName,
    /// Index into the account colour ramp of the design tokens (0-7).
    pub color_index: u8,
    /// True: conversations in this folder leave Offtray's Inbox, Unread and
    /// Priority views, and routed mail does not notify. The provider's inbox
    /// is unchanged either way.
    pub skip_inbox: bool,
    /// Sidebar order, ascending.
    pub position: u64,
    /// Conversations in the folder with unread mail (as listed by the folder view).
    pub unread_count: u64,
    /// Conversations listed by the folder view.
    pub total_count: u64,
    /// Oldest first. At most [`MAX_FOLDER_RULES`].
    pub rules: Vec<FolderRule>,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// Response of `GET /folders` (at most [`MAX_FOLDERS`] items).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderList {
    pub items: Vec<Folder>,
}

/// Body of `POST /folders`. `conflict` when the name is taken (ignoring
/// case) or the folder limit is reached.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateFolderRequest {
    pub name: FolderName,
    /// 0-7, default 0.
    #[serde(default)]
    pub color_index: u8,
    pub skip_inbox: bool,
}

/// Body of `PATCH /folders/{folderId}`. Every field optional, at least one
/// required (enforced by `validate()`); `position` moves the folder and
/// renumbers the rest.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpdateFolderRequest {
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub name: Option<FolderName>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub color_index: Option<u8>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub skip_inbox: Option<bool>,
    #[serde(
        default,
        deserialize_with = "crate::wire::present",
        skip_serializing_if = "Option::is_none"
    )]
    pub position: Option<u64>,
}

impl UpdateFolderRequest {
    /// True when no field is given.
    pub const fn is_empty(&self) -> bool {
        self.name.is_none()
            && self.color_index.is_none()
            && self.skip_inbox.is_none()
            && self.position.is_none()
    }
}

/// Body of `POST /folders/{folderId}/rules`. The server normalizes `value`
/// (trims, lowercases) and rejects a malformed one with `validation_failed`
/// on `value`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateFolderRuleRequest {
    pub kind: FolderRuleKind,
    /// 1-320 characters once trimmed.
    pub value: String,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub account_id: Option<AccountId>,
    /// Also file existing inbox conversations that match and are in no
    /// folder (and were not taken out of one by hand). At most
    /// [`MAX_APPLY_TO_EXISTING`] per request.
    #[serde(default)]
    pub apply_to_existing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateFolderRuleResult {
    pub rule: FolderRule,
    /// Existing conversations filed because of `applyToExisting`.
    pub filed_conversations: u64,
}

/// `/folders/{folderId}`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderPath {
    pub folder_id: FolderId,
}

/// `/folders/{folderId}/rules/{ruleId}`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FolderRulePath {
    pub folder_id: FolderId,
    pub rule_id: FolderRuleId,
}

/* --------------------------------------------------------------- validation */

crate::no_bounds!(Topic, FolderRuleKind, FolderPath, FolderRulePath);

impl Validate for FolderRule {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("value", &self.value, 1, FOLDER_RULE_VALUE_MAX);
    }
}

impl Validate for Folder {
    fn validate_into(&self, v: &mut Validator) {
        v.child("name", &self.name);
        v.uint(
            "colorIndex",
            u64::from(self.color_index),
            0,
            u64::from(FOLDER_COLOR_MAX),
        );
        v.uint("position", self.position, 0, u64::MAX);
        v.uint("unreadCount", self.unread_count, 0, u64::MAX);
        v.uint("totalCount", self.total_count, 0, u64::MAX);
        v.max_items("rules", self.rules.len(), MAX_FOLDER_RULES);
        v.child("rules", &self.rules);
    }
}

impl Validate for FolderList {
    fn validate_into(&self, v: &mut Validator) {
        v.max_items("items", self.items.len(), MAX_FOLDERS);
        v.child("items", &self.items);
    }
}

impl Validate for CreateFolderRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.child("name", &self.name);
        v.uint(
            "colorIndex",
            u64::from(self.color_index),
            0,
            u64::from(FOLDER_COLOR_MAX),
        );
    }
}

impl Validate for UpdateFolderRequest {
    fn validate_into(&self, v: &mut Validator) {
        if self.is_empty() {
            v.error("at least one field is required");
        }
        v.child("name", &self.name);
        if let Some(color) = self.color_index {
            v.uint(
                "colorIndex",
                u64::from(color),
                0,
                u64::from(FOLDER_COLOR_MAX),
            );
        }
        if let Some(position) = self.position {
            v.uint("position", position, 0, u64::MAX);
        }
    }
}

impl Validate for CreateFolderRuleRequest {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("value", self.value.trim(), 1, FOLDER_RULE_VALUE_MAX);
    }
}

impl Validate for CreateFolderRuleResult {
    fn validate_into(&self, v: &mut Validator) {
        v.child("rule", &self.rule);
        v.uint("filedConversations", self.filed_conversations, 0, u64::MAX);
    }
}

/// True when `name` (already trimmed) fits a folder name.
pub fn folder_name_fits(name: &str) -> bool {
    (1..=FOLDER_NAME_MAX).contains(&utf16_len(name))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn names_are_checked_trimmed() {
        assert!(FolderName::from("  Receipts ").validate().is_ok());
        assert!(FolderName::from("   ").validate().is_err());
        assert!(FolderName::from("x".repeat(65)).validate().is_err());
        assert!(
            FolderName::from(format!(" {} ", "x".repeat(64)))
                .validate()
                .is_ok()
        );
    }

    #[test]
    fn update_needs_a_field() {
        assert!(UpdateFolderRequest::default().validate().is_err());
        let r = UpdateFolderRequest {
            skip_inbox: Some(true),
            ..UpdateFolderRequest::default()
        };
        assert!(r.validate().is_ok());
        let r = UpdateFolderRequest {
            color_index: Some(8),
            ..UpdateFolderRequest::default()
        };
        assert!(r.validate().is_err());
    }

    #[test]
    fn topics_round_trip() {
        for t in Topic::ALL {
            assert_eq!(Topic::parse(t.as_str()), Some(t));
            assert_eq!(serde_json::to_value(t).unwrap(), t.as_str());
        }
        assert_eq!(Topic::parse("Newsletter"), None);
        for k in FolderRuleKind::ALL {
            assert_eq!(FolderRuleKind::parse(k.as_str()), Some(k));
        }
    }
}
