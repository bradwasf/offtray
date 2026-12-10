//! Strict validation of model output. Nothing the model writes is trusted:
//!
//! - a reply with tool calls is refused (none were offered);
//! - the content must be exactly one JSON object of the task's shape, with
//!   no unknown or duplicate keys, at most [`MAX_CONTENT_BYTES`];
//! - every string is cleaned of hidden characters and must fit the
//!   contract's bounds after cleaning; an oversized answer is refused, not
//!   cut;
//! - label names are mapped onto the offered labels (exact match, then
//!   case-insensitive); anything else, and labels the conversation already
//!   has, are dropped and counted;
//! - a folder name is mapped the same way onto the offered folders; any
//!   other name, or the folder the conversation is already in, becomes
//!   `null` with `dropped: 1`.
//!
//! The result is data for display as plain text. Nothing here, or anywhere
//! in this crate, can act on it.

use offtray_contracts::ai::{
    AiActionItem, AiFolderSuggestion, AiLabelSuggestion, AiTask, AiTaskResult,
};
use offtray_contracts::{FolderId, MailboxId};
use serde::Deserialize;

use crate::client::ChatReply;
use crate::error::AiError;
use crate::prompt::{FolderChoice, LabelChoice};
use crate::text::{clean_line, clean_multiline, utf16_len};

/// Largest model output accepted.
pub const MAX_CONTENT_BYTES: usize = 32 * 1024;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SummaryOut {
    summary: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemsOut {
    items: Vec<ItemOut>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemOut {
    text: String,
    due: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LabelsOut {
    labels: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct FolderOut {
    /// Required (explicit `null` for none): a missing key is refused.
    #[serde(deserialize_with = "Option::deserialize")]
    folder: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReplyOut {
    body: String,
}

/// What the validator needs besides the reply.
#[derive(Debug, Clone, Copy)]
pub struct OutputContext<'a> {
    pub task: AiTask,
    pub model: &'a str,
    pub input_truncated: bool,
    /// The labels offered in the prompt.
    pub labels: &'a [LabelChoice],
    /// Labels or folders the conversation already carries.
    pub applied: &'a [MailboxId],
    /// The app-only folders offered in the prompt.
    pub folders: &'a [FolderChoice],
    /// The app-only folder the conversation is already in.
    pub current_folder: Option<&'a FolderId>,
}

fn parse<T: for<'de> Deserialize<'de>>(content: &str) -> Result<T, AiError> {
    serde_json::from_str(content.trim()).map_err(|_| AiError::InvalidOutput("schema"))
}

fn bounded(value: String, max: usize, what: &'static str) -> Result<String, AiError> {
    if value.is_empty() {
        return Err(AiError::InvalidOutput(what));
    }
    if utf16_len(&value) > max {
        return Err(AiError::InvalidOutput("too_long"));
    }
    Ok(value)
}

/// Validates `reply` for `ctx.task`.
pub fn validate(reply: &ChatReply, ctx: &OutputContext<'_>) -> Result<AiTaskResult, AiError> {
    if reply.tool_calls {
        return Err(AiError::InvalidOutput("tool_call"));
    }
    if reply.content.len() > MAX_CONTENT_BYTES {
        return Err(AiError::InvalidOutput("too_long"));
    }
    if !reply.content.trim_start().starts_with('{') {
        return Err(AiError::InvalidOutput("not_json"));
    }
    let model = ctx.model.to_owned();
    let input_truncated = ctx.input_truncated;
    Ok(match ctx.task {
        AiTask::Summarize => {
            let out: SummaryOut = parse(&reply.content)?;
            AiTaskResult::Summarize {
                model,
                input_truncated,
                summary: bounded(clean_multiline(&out.summary), 1500, "empty")?,
            }
        }
        AiTask::ActionItems => {
            let out: ItemsOut = parse(&reply.content)?;
            if out.items.len() > 10 {
                return Err(AiError::InvalidOutput("too_many"));
            }
            let mut items = Vec::with_capacity(out.items.len());
            for item in out.items {
                let text = bounded(clean_line(&item.text), 300, "empty")?;
                let due = match item.due.map(|d| clean_line(&d)) {
                    Some(d) if d.is_empty() => None,
                    Some(d) => Some(bounded(d, 80, "empty")?),
                    None => None,
                };
                items.push(AiActionItem { text, due });
            }
            AiTaskResult::ActionItems {
                model,
                input_truncated,
                items,
            }
        }
        AiTask::SuggestLabels => labels(&reply.content, ctx, model)?,
        AiTask::SuggestFolder => folder(&reply.content, ctx, model)?,
        AiTask::DraftReply => {
            let out: ReplyOut = parse(&reply.content)?;
            AiTaskResult::DraftReply {
                model,
                input_truncated,
                body: bounded(clean_multiline(&out.body), 4000, "empty")?,
            }
        }
    })
}

fn labels(content: &str, ctx: &OutputContext<'_>, model: String) -> Result<AiTaskResult, AiError> {
    let out: LabelsOut = parse(content)?;
    if out.labels.len() > 5 {
        return Err(AiError::InvalidOutput("too_many"));
    }
    let mut labels: Vec<AiLabelSuggestion> = Vec::new();
    let mut dropped = 0u64;
    for raw in out.labels {
        let name = clean_line(&raw);
        let found = ctx.labels.iter().find(|l| l.name == name).or_else(|| {
            ctx.labels
                .iter()
                .find(|l| l.name.to_lowercase() == name.to_lowercase())
        });
        match found {
            Some(l)
                if !ctx.applied.contains(&l.mailbox_id)
                    && !labels.iter().any(|x| x.mailbox_id == l.mailbox_id) =>
            {
                labels.push(AiLabelSuggestion {
                    mailbox_id: l.mailbox_id.clone(),
                    name: l.name.clone(),
                });
            }
            _ => dropped += 1,
        }
    }
    Ok(AiTaskResult::SuggestLabels {
        model,
        input_truncated: ctx.input_truncated,
        labels,
        dropped,
    })
}

/// One offered folder or `null`; any other name, or the conversation's
/// current folder, is dropped (`null`, `dropped: 1`).
fn folder(content: &str, ctx: &OutputContext<'_>, model: String) -> Result<AiTaskResult, AiError> {
    let out: FolderOut = parse(content)?;
    let (folder, dropped) = match out.folder.map(|raw| clean_line(&raw)) {
        None => (None, 0),
        Some(name) if name.is_empty() => (None, 0),
        Some(name) => match find_folder(ctx.folders, &name) {
            Some(f) if ctx.current_folder != Some(&f.folder_id) => (
                Some(AiFolderSuggestion {
                    folder_id: f.folder_id.clone(),
                    name: f.name.clone(),
                }),
                0,
            ),
            _ => (None, 1),
        },
    };
    Ok(AiTaskResult::SuggestFolder {
        model,
        input_truncated: ctx.input_truncated,
        folder,
        dropped,
    })
}

/// An offered folder by exact name, then ignoring case.
fn find_folder<'a>(folders: &'a [FolderChoice], name: &str) -> Option<&'a FolderChoice> {
    folders.iter().find(|f| f.name == name).or_else(|| {
        let lower = name.to_lowercase();
        folders.iter().find(|f| f.name.to_lowercase() == lower)
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn reply(s: &str) -> ChatReply {
        ChatReply {
            content: s.to_owned(),
            tool_calls: false,
        }
    }

    fn ctx(task: AiTask) -> OutputContext<'static> {
        OutputContext {
            task,
            model: "m",
            input_truncated: false,
            labels: &[],
            applied: &[],
            folders: &[],
            current_folder: None,
        }
    }

    fn code(r: Result<AiTaskResult, AiError>) -> &'static str {
        match r {
            Err(AiError::InvalidOutput(c)) => c,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn well_formed_output_passes() {
        let r = validate(
            &reply(r#" {"summary": "Alice wants the plan."} "#),
            &ctx(AiTask::Summarize),
        )
        .unwrap();
        assert_eq!(
            r,
            AiTaskResult::Summarize {
                model: "m".into(),
                input_truncated: false,
                summary: "Alice wants the plan.".into()
            }
        );
        let r = validate(
            &reply(r#"{"items": [{"text": "Send plan", "due": "Friday"}, {"text": "Call", "due": ""}]}"#),
            &ctx(AiTask::ActionItems),
        )
        .unwrap();
        let AiTaskResult::ActionItems { items, .. } = r else {
            panic!()
        };
        assert_eq!(items[1].due, None);
    }

    #[test]
    fn malformed_output_is_refused() {
        assert_eq!(
            code(validate(
                &reply("Sure! Here you go"),
                &ctx(AiTask::Summarize)
            )),
            "not_json"
        );
        assert_eq!(
            code(validate(
                &reply("```json\n{}\n```"),
                &ctx(AiTask::Summarize)
            )),
            "not_json"
        );
        assert_eq!(
            code(validate(
                &reply(r#"{"summary": 5}"#),
                &ctx(AiTask::Summarize)
            )),
            "schema"
        );
        assert_eq!(
            code(validate(
                &reply(r#"{"summary": "a", "action": "send"}"#),
                &ctx(AiTask::Summarize)
            )),
            "schema"
        );
        assert_eq!(
            code(validate(
                &reply(r#"{"summary": "a", "summary": "b"}"#),
                &ctx(AiTask::Summarize)
            )),
            "schema"
        );
        assert_eq!(
            code(validate(
                &reply(r#"{"summary": "a"} {"summary": "b"}"#),
                &ctx(AiTask::Summarize)
            )),
            "schema"
        );
        assert_eq!(
            code(validate(
                &reply(r#"{"summary": "\u200b "}"#),
                &ctx(AiTask::Summarize)
            )),
            "empty"
        );
        assert_eq!(
            code(validate(
                &reply(r#"{"body": "x"}"#),
                &ctx(AiTask::Summarize)
            )),
            "schema"
        );
        let mut tool = reply(r#"{"summary": "a"}"#);
        tool.tool_calls = true;
        assert_eq!(code(validate(&tool, &ctx(AiTask::Summarize))), "tool_call");
    }

    #[test]
    fn oversized_output_is_refused_not_cut() {
        let long = format!(r#"{{"summary": "{}"}}"#, "a".repeat(1501));
        assert_eq!(
            code(validate(&reply(&long), &ctx(AiTask::Summarize))),
            "too_long"
        );
        let huge = format!(r#"{{"summary": "{}"}}"#, "a".repeat(MAX_CONTENT_BYTES));
        assert_eq!(
            code(validate(&reply(&huge), &ctx(AiTask::Summarize))),
            "too_long"
        );
        let items: Vec<String> = (0..11)
            .map(|i| format!(r#"{{"text": "t{i}", "due": null}}"#))
            .collect();
        let many = format!(r#"{{"items": [{}]}}"#, items.join(","));
        assert_eq!(
            code(validate(&reply(&many), &ctx(AiTask::ActionItems))),
            "too_many"
        );
        let reply_long = format!(r#"{{"body": "{}"}}"#, "b".repeat(4001));
        assert_eq!(
            code(validate(&reply(&reply_long), &ctx(AiTask::DraftReply))),
            "too_long"
        );
    }

    #[test]
    fn labels_outside_the_allowed_set_are_dropped() {
        let id = |s: &str| s.parse::<MailboxId>().unwrap();
        let labels = vec![
            LabelChoice {
                mailbox_id: id("01JK3V7Q9ZMBOX000000000002"),
                name: "Projects / Harbor".into(),
            },
            LabelChoice {
                mailbox_id: id("01JK3V7Q9ZMBOX000000000003"),
                name: "Receipts".into(),
            },
        ];
        let applied = vec![id("01JK3V7Q9ZMBOX000000000003")];
        let c = OutputContext {
            task: AiTask::SuggestLabels,
            model: "m",
            input_truncated: false,
            labels: &labels,
            applied: &applied,
            folders: &[],
            current_folder: None,
        };
        let r = validate(
            &reply(r#"{"labels": ["projects / harbor", "Projects / Harbor", "Receipts", "Trash", "<img src=x>"]}"#),
            &c,
        )
        .unwrap();
        let AiTaskResult::SuggestLabels {
            labels: got,
            dropped,
            ..
        } = r
        else {
            panic!()
        };
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].name, "Projects / Harbor");
        assert_eq!(dropped, 4);
    }

    #[test]
    fn html_in_output_stays_text() {
        // Kept as literal text (the UI renders text, never markup) but
        // stripped of hidden characters.
        let r = validate(
            &reply(r#"{"summary": "<script>alert(1)</script>\u202e\u0007 done"}"#),
            &ctx(AiTask::Summarize),
        )
        .unwrap();
        let AiTaskResult::Summarize { summary, .. } = r else {
            panic!()
        };
        assert_eq!(summary, "<script>alert(1)</script> done");
    }

    #[test]
    fn folders_outside_the_offered_set_become_null() {
        let id = |s: &str| s.parse::<FolderId>().unwrap();
        let folders = vec![
            FolderChoice {
                folder_id: id("fld-receipts"),
                name: "Receipts".into(),
            },
            FolderChoice {
                folder_id: id("fld-lists"),
                name: "Lists".into(),
            },
        ];
        let current = id("fld-lists");
        let c = OutputContext {
            task: AiTask::SuggestFolder,
            model: "m",
            input_truncated: false,
            labels: &[],
            applied: &[],
            folders: &folders,
            current_folder: Some(&current),
        };
        let run = |s: &str| match validate(&reply(s), &c).unwrap() {
            AiTaskResult::SuggestFolder {
                folder, dropped, ..
            } => (folder.map(|f| (f.folder_id, f.name)), dropped),
            other => panic!("{other:?}"),
        };
        assert_eq!(
            run(r#"{"folder": "receipts"}"#),
            (Some((id("fld-receipts"), "Receipts".to_owned())), 0)
        );
        assert_eq!(run(r#"{"folder": null}"#), (None, 0));
        assert_eq!(run(r#"{"folder": "\u200b"}"#), (None, 0));
        // Unknown, hostile or already-current names: null, counted.
        assert_eq!(run(r#"{"folder": "Trash"}"#), (None, 1));
        assert_eq!(run(r#"{"folder": "<img src=x>"}"#), (None, 1));
        assert_eq!(run(r#"{"folder": "Lists"}"#), (None, 1));
        // Anything but one nullable string is refused.
        assert_eq!(
            code(validate(&reply(r#"{"folder": ["Receipts"]}"#), &c)),
            "schema"
        );
        assert_eq!(
            code(validate(
                &reply(r#"{"folder": "Receipts", "apply": true}"#),
                &c
            )),
            "schema"
        );
        assert_eq!(code(validate(&reply("{}"), &c)), "schema");
    }
}
