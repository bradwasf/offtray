//! Mutations as Graph message updates and folder moves. Nothing here ever
//! deletes a message: trash is a move to Deleted Items, and
//! `permanentDelete` is never called.
//!
//! | mutation | Graph call |
//! | --- | --- |
//! | `set_flags` seen / flagged | `PATCH` `isRead` / `flag.flagStatus` |
//! | `archive` | `move` to Archive (unsupported without one) |
//! | `restore_to_inbox` | `move` to Inbox |
//! | `trash` | `move` to Deleted Items |
//! | `spam` | `move` to Junk Email |
//! | `move` | `move` to the target folder |
//! | `add_mailbox` | `copy` to the target folder (a folder copy) |
//! | `remove_mailbox` | unsupported (it would delete a folder copy) |
//!
//! Each message's current state is read first (`$select=id,parentFolderId,
//! isRead,isDraft,flag`), so outcomes are exact: `applied`, `noop` (already
//! in that state or folder) or `not_found`. A move keeps the message's
//! immutable id, so the new key is `<target folder>~<id>`; a copy has a new
//! id.

use std::collections::BTreeMap;

use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, MutableFlag, MutationItemOutcome, MutationItemStatus, MutationOutcome,
    OutcomeError, ProviderError, ProviderMutation,
};
use serde_json::{Map, Value, json};
use tracing::debug;

use crate::adapter::Inner;
use crate::api::{MessageJson, STATE_SELECT};
use crate::message::{message_key, parse_key};

#[derive(Debug, Clone, PartialEq, Eq)]
enum Action {
    Flags {
        seen: Option<bool>,
        flagged: Option<bool>,
    },
    Move(String),
    Copy(String),
    /// The target folder does not exist: every item fails with `not_found`.
    UnknownTarget,
}

fn wanted(flag: MutableFlag, add: &[MutableFlag], remove: &[MutableFlag]) -> Option<bool> {
    match (add.contains(&flag), remove.contains(&flag)) {
        (true, false) => Some(true),
        (false, true) => Some(false),
        _ => None,
    }
}

fn no_folder(what: &str) -> ProviderError {
    ProviderError::unsupported(format!("This mailbox has no {what} folder."))
        .with_diagnostic("mutate:no-role-folder")
}

async fn action(
    inner: &Inner,
    mutation: &ProviderMutation,
    cancel: &CancellationToken,
) -> Result<Action, ProviderError> {
    let wk = inner.well_known(cancel).await?;
    Ok(match mutation {
        ProviderMutation::SetFlags { add, remove, .. } => Action::Flags {
            seen: wanted(MutableFlag::Seen, add, remove),
            flagged: wanted(MutableFlag::Flagged, add, remove),
        },
        ProviderMutation::Archive { .. } => {
            Action::Move(wk.archive.clone().ok_or_else(|| no_folder("Archive"))?)
        }
        ProviderMutation::RestoreToInbox { .. } => Action::Move(wk.inbox.clone()),
        ProviderMutation::Trash { .. } => {
            Action::Move(wk.trash.clone().ok_or_else(|| no_folder("Deleted Items"))?)
        }
        ProviderMutation::Spam { .. } => {
            Action::Move(wk.junk.clone().ok_or_else(|| no_folder("Junk Email"))?)
        }
        ProviderMutation::Move { to_mailbox_key, .. } => {
            if inner
                .folders_with(to_mailbox_key, cancel)
                .await?
                .contains(to_mailbox_key)
            {
                Action::Move(to_mailbox_key.clone())
            } else {
                Action::UnknownTarget
            }
        }
        ProviderMutation::AddMailbox { mailbox_key, .. } => {
            if inner
                .folders_with(mailbox_key, cancel)
                .await?
                .contains(mailbox_key)
            {
                Action::Copy(mailbox_key.clone())
            } else {
                Action::UnknownTarget
            }
        }
        ProviderMutation::RemoveMailbox { .. } => {
            return Err(ProviderError::unsupported(
                "Removing a message from a folder would delete it; use move or trash.",
            )
            .with_diagnostic("graph:folders-remove-mailbox"));
        }
    })
}

/// True for failures that concern the whole request rather than one item.
fn whole_request(e: &ProviderError) -> bool {
    e.is_cancelled()
        || matches!(
            e.category,
            ErrorCategory::Auth
                | ErrorCategory::RateLimited
                | ErrorCategory::Transient
                | ErrorCategory::Tls
        )
}

fn outcome(key: &str, status: MutationItemStatus) -> MutationItemOutcome {
    MutationItemOutcome {
        key: key.to_owned(),
        status,
        new_key: None,
        new_mailbox_key: None,
        error: None,
    }
}

fn failed(key: &str, e: &ProviderError) -> MutationItemOutcome {
    MutationItemOutcome {
        error: Some(OutcomeError {
            category: e.category,
            message: e.message.clone(),
        }),
        ..outcome(key, MutationItemStatus::Failed)
    }
}

fn unknown_target() -> ProviderError {
    ProviderError::not_found("The target folder does not exist.").with_diagnostic("mutate:target")
}

/// True when the message is already in `dest`. `parentFolderId` decides;
/// when Graph reports it in a form the folder listing does not use, the
/// key's folder decides.
fn already_in(inner: &Inner, current: &MessageJson, key_folder: &str, dest: &str) -> bool {
    match current.parent_folder_id.as_deref() {
        Some(p) if p == dest => true,
        Some(p) if inner.knows_folder(p) => false,
        _ => key_folder == dest,
    }
}

/// Applies `action` to one message.
async fn apply_one(
    inner: &Inner,
    action: &Action,
    key: &str,
    cancel: &CancellationToken,
) -> Result<MutationItemOutcome, ProviderError> {
    let Some((key_folder, id)) = parse_key(key) else {
        return Ok(outcome(key, MutationItemStatus::NotFound));
    };
    let Some(current) = inner.api.get_message(id, STATE_SELECT, cancel).await? else {
        return Ok(outcome(key, MutationItemStatus::NotFound));
    };
    match action {
        Action::UnknownTarget => Ok(failed(key, &unknown_target())),
        Action::Flags { seen, flagged } => {
            let mut body = Map::new();
            if let Some(s) = *seen
                && current.is_read != Some(s)
            {
                body.insert("isRead".to_owned(), Value::Bool(s));
            }
            let is_flagged = current
                .flag
                .as_ref()
                .is_some_and(crate::api::FlagJson::flagged);
            if let Some(f) = *flagged
                && is_flagged != f
            {
                let status = if f { "flagged" } else { "notFlagged" };
                body.insert("flag".to_owned(), json!({ "flagStatus": status }));
            }
            if body.is_empty() {
                return Ok(outcome(key, MutationItemStatus::Noop));
            }
            if inner.api.patch(id, Value::Object(body), cancel).await? {
                Ok(outcome(key, MutationItemStatus::Applied))
            } else {
                Ok(outcome(key, MutationItemStatus::NotFound))
            }
        }
        Action::Move(dest) | Action::Copy(dest) => {
            if already_in(inner, &current, key_folder, dest) {
                return Ok(outcome(key, MutationItemStatus::Noop));
            }
            let copy = matches!(action, Action::Copy(_));
            let Some(result) = inner.api.move_or_copy(id, dest, copy, cancel).await? else {
                return Ok(outcome(key, MutationItemStatus::NotFound));
            };
            let new_id = if crate::api::is_graph_id(&result.id) {
                result.id
            } else if copy {
                return Err(ProviderError::transient(
                    "Microsoft Graph sent an unreadable response.",
                )
                .with_diagnostic("mutate:copy-id"));
            } else {
                id.to_owned()
            };
            Ok(MutationItemOutcome {
                new_key: Some(message_key(dest, &new_id)),
                new_mailbox_key: Some(dest.clone()),
                ..outcome(key, MutationItemStatus::Applied)
            })
        }
    }
}

pub(crate) async fn mutate(
    inner: &Inner,
    mutation: &ProviderMutation,
    cancel: &CancellationToken,
) -> Result<MutationOutcome, ProviderError> {
    let action = action(inner, mutation, cancel).await?;
    let keys = mutation.keys();
    let mut done: BTreeMap<&str, MutationItemOutcome> = BTreeMap::new();
    let mut applied_any = false;
    for key in keys {
        if done.contains_key(key.as_str()) {
            continue;
        }
        let item = match apply_one(inner, &action, key, cancel).await {
            Ok(item) => item,
            Err(e) if e.is_cancelled() || (!applied_any && whole_request(&e)) => return Err(e),
            Err(e) => failed(key, &e),
        };
        applied_any |= item.status == MutationItemStatus::Applied;
        done.insert(key.as_str(), item);
    }
    let items: Vec<MutationItemOutcome> = keys
        .iter()
        .map(|k| {
            done.get(k.as_str())
                .cloned()
                .unwrap_or_else(|| outcome(k, MutationItemStatus::NotFound))
        })
        .collect();
    debug!(
        op = "mutate",
        items = items.len(),
        applied = items
            .iter()
            .filter(|i| i.status == MutationItemStatus::Applied)
            .count(),
        "mutation applied"
    );
    Ok(MutationOutcome { items })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wanted_flags() {
        let s = MutableFlag::Seen;
        assert_eq!(wanted(s, &[s], &[]), Some(true));
        assert_eq!(wanted(s, &[], &[s]), Some(false));
        assert_eq!(wanted(s, &[s], &[s]), None);
        assert_eq!(wanted(s, &[], &[]), None);
    }
}
