//! Optional local AI features (`ai.ts`): owner settings, the models of the
//! local server, and task requests and their validated results.
//!
//! These are wire types only. The loopback rule for `AiSettings::endpoint`
//! is enforced by `offtray-ai` (on save and on every connection); here only
//! the contract's lengths are checked.

use serde::{Deserialize, Serialize};

use crate::ids::{ConversationId, FolderId, MailboxId, OperationId};
use crate::validate::{Validate, Validator};

/// Where a stock Ollama install listens (`DEFAULT_AI_ENDPOINT`).
pub const DEFAULT_AI_ENDPOINT: &str = "http://127.0.0.1:11434";

/// `AiSettings`: off by default; while off no request is ever made.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiSettings {
    pub enabled: bool,
    /// Base URL of the local model server (1-100 characters, loopback only).
    pub endpoint: String,
    /// The chosen model (1-200 characters); `None` until the owner picks one.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub model: Option<String>,
}

impl Default for AiSettings {
    /// The TypeScript `DEFAULT_AI_SETTINGS`.
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: DEFAULT_AI_ENDPOINT.to_owned(),
            model: None,
        }
    }
}

/// One model installed on the local server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiModel {
    /// 1-200 characters.
    pub name: String,
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub size_bytes: Option<u64>,
    /// At most 32 characters.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub parameter_size: Option<String>,
    /// At most 64 characters.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub family: Option<String>,
}

/// `GET /ai/models` (at most 200 items).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiModelList {
    pub items: Vec<AiModel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiTask {
    Summarize,
    ActionItems,
    SuggestLabels,
    DraftReply,
    /// Which of the owner's app-only folders fits (ADR 0025). Applied only
    /// by the owner's click.
    SuggestFolder,
}

impl AiTask {
    /// The wire string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Summarize => "summarize",
            Self::ActionItems => "action_items",
            Self::SuggestLabels => "suggest_labels",
            Self::DraftReply => "draft_reply",
            Self::SuggestFolder => "suggest_folder",
        }
    }
}

/// Body of `POST /ai/tasks`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiTaskRequest {
    pub task_id: OperationId,
    pub task: AiTask,
    pub conversation_id: ConversationId,
}

/// `/ai/tasks/{taskId}/cancel`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiTaskPath {
    pub task_id: OperationId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiActionItem {
    /// 1-300 characters, plain text.
    pub text: String,
    /// 1-80 characters as the mail words it; never parsed.
    #[serde(deserialize_with = "crate::wire::nullable")]
    pub due: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiLabelSuggestion {
    pub mailbox_id: MailboxId,
    /// 1-1024 characters: the display path joined with ` / `.
    pub name: String,
}

/// An existing app-only folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AiFolderSuggestion {
    pub folder_id: FolderId,
    /// 1-64 characters.
    pub name: String,
}

/// A validated suggestion, discriminated by `task`. Free text is plain text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "task",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum AiTaskResult {
    Summarize {
        model: String,
        input_truncated: bool,
        /// 1-1500 characters.
        summary: String,
    },
    ActionItems {
        model: String,
        input_truncated: bool,
        /// At most 10.
        items: Vec<AiActionItem>,
    },
    SuggestLabels {
        model: String,
        input_truncated: bool,
        /// At most 5.
        labels: Vec<AiLabelSuggestion>,
        dropped: u64,
    },
    DraftReply {
        model: String,
        input_truncated: bool,
        /// 1-4000 characters.
        body: String,
    },
    SuggestFolder {
        model: String,
        input_truncated: bool,
        /// `None` when the model chose none, or named a folder that does not
        /// exist (then `dropped` is 1).
        #[serde(deserialize_with = "crate::wire::nullable")]
        folder: Option<AiFolderSuggestion>,
        /// 0 or 1.
        dropped: u64,
    },
}

impl AiTaskResult {
    pub const fn task(&self) -> AiTask {
        match self {
            Self::Summarize { .. } => AiTask::Summarize,
            Self::ActionItems { .. } => AiTask::ActionItems,
            Self::SuggestLabels { .. } => AiTask::SuggestLabels,
            Self::DraftReply { .. } => AiTask::DraftReply,
            Self::SuggestFolder { .. } => AiTask::SuggestFolder,
        }
    }
}

/* --------------------------------------------------------------- validation */

crate::no_bounds!(AiTask, AiTaskRequest, AiTaskPath);

impl Validate for AiSettings {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("endpoint", &self.endpoint, 1, 100);
        v.opt_str_len("model", self.model.as_deref(), 1, 200);
    }
}

impl Validate for AiModel {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("name", &self.name, 1, 200);
        if let Some(n) = self.size_bytes {
            v.uint("sizeBytes", n, 0, u64::MAX);
        }
        v.opt_str_len("parameterSize", self.parameter_size.as_deref(), 0, 32);
        v.opt_str_len("family", self.family.as_deref(), 0, 64);
    }
}

impl Validate for AiModelList {
    fn validate_into(&self, v: &mut Validator) {
        v.max_items("items", self.items.len(), 200);
        v.at("items", |v| {
            for (i, m) in self.items.iter().enumerate() {
                v.at(i, |v| m.validate_into(v));
            }
        });
    }
}

impl Validate for AiActionItem {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("text", &self.text, 1, 300);
        v.opt_str_len("due", self.due.as_deref(), 1, 80);
    }
}

impl Validate for AiLabelSuggestion {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("name", &self.name, 1, 1024);
    }
}

impl Validate for AiFolderSuggestion {
    fn validate_into(&self, v: &mut Validator) {
        v.str_len("name", &self.name, 1, 64);
    }
}

impl Validate for AiTaskResult {
    fn validate_into(&self, v: &mut Validator) {
        let model = match self {
            Self::Summarize { model, summary, .. } => {
                v.str_len("summary", summary, 1, 1500);
                model
            }
            Self::ActionItems { model, items, .. } => {
                v.max_items("items", items.len(), 10);
                v.at("items", |v| {
                    for (i, item) in items.iter().enumerate() {
                        v.at(i, |v| item.validate_into(v));
                    }
                });
                model
            }
            Self::SuggestLabels {
                model,
                labels,
                dropped,
                ..
            } => {
                v.max_items("labels", labels.len(), 5);
                v.at("labels", |v| {
                    for (i, l) in labels.iter().enumerate() {
                        v.at(i, |v| l.validate_into(v));
                    }
                });
                v.uint("dropped", *dropped, 0, u64::MAX);
                model
            }
            Self::DraftReply { model, body, .. } => {
                v.str_len("body", body, 1, 4000);
                model
            }
            Self::SuggestFolder {
                model,
                folder,
                dropped,
                ..
            } => {
                v.child("folder", folder);
                v.uint("dropped", *dropped, 0, 1);
                model
            }
        };
        v.str_len("model", model, 1, 200);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn defaults_are_off() {
        let d = AiSettings::default();
        assert!(!d.enabled);
        assert_eq!(d.endpoint, DEFAULT_AI_ENDPOINT);
        assert_eq!(d.model, None);
        assert!(d.validate().is_ok());
    }

    #[test]
    fn result_lengths_are_checked() {
        let r = AiTaskResult::Summarize {
            model: "m".into(),
            input_truncated: false,
            summary: String::new(),
        };
        assert!(r.validate().is_err());
        let r = AiTaskResult::DraftReply {
            model: "m".into(),
            input_truncated: false,
            body: "x".repeat(4001),
        };
        assert!(r.validate().is_err());
    }
}
