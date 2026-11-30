//! Mutations and drafts. Per-item outcomes; never a destructive substitute:
//!
//! - moves use UID MOVE, or UID COPY + `\Deleted` + UID EXPUNGE of exactly
//!   those UIDs (UIDPLUS). With neither, items fail as `unsupported`; a plain
//!   EXPUNGE or CLOSE (which could remove unrelated mail) is never issued.
//! - trash and spam are moves, never permanent deletions.
//! - mutations are never retried on a new connection.

use std::collections::{BTreeMap, HashMap};

use offtray_contracts::ErrorCategory;
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{
    CancellationToken, MutableFlag, MutationItemOutcome, MutationItemStatus, MutationOutcome,
    OutcomeError, ProviderError, ProviderMutation, SaveDraftRequest, SavedDraft,
};

use crate::adapter::{ImapSmtpAdapter, imap_op};
use crate::errors::OpError;
use crate::imap::{ImapSession, MailboxStatus};
use crate::keys::{mailbox_path, message_key, parse_message_key};
use crate::mailboxes::{MailboxInfo, find_role};
use crate::message::message_id_of;
use crate::uidset::sequence_set;

struct Group {
    path: String,
    uid_validity: u32,
    items: Vec<(String, u32)>,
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

fn failed(key: &str, error: &ProviderError) -> MutationItemOutcome {
    MutationItemOutcome {
        error: Some(OutcomeError {
            category: error.category,
            message: error.message.clone(),
        }),
        ..outcome(key, MutationItemStatus::Failed)
    }
}

fn unsupported(key: &str, message: &str) -> MutationItemOutcome {
    failed(key, &ProviderError::unsupported(message))
}

fn dedup(keys: &[String]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    keys.iter()
        .filter(|k| seen.insert(k.as_str()))
        .cloned()
        .collect()
}

/// Groups keys by folder; malformed keys become `not_found` outcomes.
fn group(keys: &[String], outcomes: &mut Vec<MutationItemOutcome>) -> Vec<Group> {
    let mut groups: BTreeMap<(String, u32), Group> = BTreeMap::new();
    for key in dedup(keys) {
        let Ok(loc) = parse_message_key(&key) else {
            outcomes.push(outcome(&key, MutationItemStatus::NotFound));
            continue;
        };
        groups
            .entry((loc.path.clone(), loc.uid_validity))
            .or_insert_with(|| Group {
                path: loc.path.clone(),
                uid_validity: loc.uid_validity,
                items: Vec::new(),
            })
            .items
            .push((key, loc.uid));
    }
    groups.into_values().collect()
}

/// SELECTs the group's folder read-write and returns the flags of the UIDs
/// that still exist, or `None` when the folder or its UIDVALIDITY is gone.
async fn select_existing(
    s: &mut ImapSession,
    g: &Group,
) -> Result<Option<HashMap<u32, Vec<String>>>, OpError> {
    let status: MailboxStatus = match s.select(&g.path).await {
        Ok(st) => st,
        Err(OpError::Provider(e)) if e.category == ErrorCategory::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if status.uid_validity != g.uid_validity {
        return Ok(None);
    }
    let set = sequence_set(g.items.iter().map(|(_, u)| *u));
    let wanted: std::collections::HashSet<u32> = g.items.iter().map(|(_, u)| *u).collect();
    Ok(Some(
        s.fetch_flags(&set, None)
            .await?
            .into_iter()
            .filter(|(u, _)| wanted.contains(u))
            .collect(),
    ))
}

fn has_flag(flags: &[String], name: &str) -> bool {
    flags.iter().any(|f| f.eq_ignore_ascii_case(name))
}

const fn flag_name(flag: MutableFlag) -> &'static str {
    match flag {
        MutableFlag::Seen => "\\Seen",
        MutableFlag::Flagged => "\\Flagged",
    }
}

pub(crate) async fn apply(
    adapter: &ImapSmtpAdapter,
    mutation: &ProviderMutation,
    cancel: &CancellationToken,
) -> Result<MutationOutcome, ProviderError> {
    match mutation {
        ProviderMutation::SetFlags { keys, add, remove } => {
            set_flags(adapter, keys, add, remove, cancel).await
        }
        // Removing a folder copy would be an expunge.
        ProviderMutation::RemoveMailbox { .. } => Err(ProviderError::unsupported(
            "Removing a message from a folder would delete it; use move or trash.",
        )
        .with_diagnostic("imap:folders-remove-mailbox")),
        // On folders, adding a mailbox is a copy into that folder.
        ProviderMutation::AddMailbox { keys, mailbox_key } => {
            if !adapter.server_caps().uidplus {
                // Without COPYUID the copy's key would be unknown.
                return Err(ProviderError::unsupported(
                    "The server cannot report where a copy was placed.",
                )
                .with_diagnostic("imap:no-uidplus"));
            }
            let mut guard = adapter.primary.lock().await;
            let list = adapter.mailboxes(&mut guard, cancel).await?;
            let target = mailbox_path(mailbox_key).ok().and_then(|path| {
                list.iter()
                    .find(|m| m.path == path && m.selectable)
                    .cloned()
            });
            let Some(target) = target else {
                let e = ProviderError::not_found("The target folder does not exist.");
                return Ok(MutationOutcome {
                    items: dedup(keys).iter().map(|k| failed(k, &e)).collect(),
                });
            };
            transfer(adapter, &mut guard, keys, &target, Transfer::Copy, cancel).await
        }
        ProviderMutation::Move {
            keys,
            to_mailbox_key,
        } => {
            require_move(adapter)?;
            let mut guard = adapter.primary.lock().await;
            let list = adapter.mailboxes(&mut guard, cancel).await?;
            let target = mailbox_path(to_mailbox_key).ok().and_then(|path| {
                list.iter()
                    .find(|m| m.path == path && m.selectable)
                    .cloned()
            });
            let Some(target) = target else {
                let e = ProviderError::not_found("The target folder does not exist.");
                return Ok(MutationOutcome {
                    items: dedup(keys).iter().map(|k| failed(k, &e)).collect(),
                });
            };
            transfer(adapter, &mut guard, keys, &target, Transfer::Move, cancel).await
        }
        ProviderMutation::Archive { keys }
        | ProviderMutation::RestoreToInbox { keys }
        | ProviderMutation::Trash { keys }
        | ProviderMutation::Spam { keys } => {
            let role = match mutation {
                ProviderMutation::Archive { .. } => MailboxRole::Archive,
                ProviderMutation::Trash { .. } => MailboxRole::Trash,
                ProviderMutation::Spam { .. } => MailboxRole::Junk,
                _ => MailboxRole::Inbox,
            };
            require_move(adapter)?;
            let mut guard = adapter.primary.lock().await;
            let list = adapter.mailboxes(&mut guard, cancel).await?;
            let Some(target) = find_role(&list, role).cloned() else {
                return Err(ProviderError::unsupported(
                    "This account has no folder for this action.",
                )
                .with_diagnostic("imap:no-role-folder"));
            };
            transfer(adapter, &mut guard, keys, &target, Transfer::Move, cancel).await
        }
    }
}

/// Moving needs MOVE, or UIDPLUS for COPY + UID EXPUNGE of exactly the moved
/// messages; anything else could delete unrelated mail.
fn require_move(adapter: &ImapSmtpAdapter) -> Result<(), ProviderError> {
    let caps = adapter.server_caps();
    if caps.r#move || caps.uidplus {
        Ok(())
    } else {
        Err(ProviderError::unsupported(
            "The server supports neither MOVE nor UIDPLUS; moving could delete unrelated mail.",
        )
        .with_diagnostic("imap:no-move"))
    }
}

async fn set_flags(
    adapter: &ImapSmtpAdapter,
    keys: &[String],
    add: &[MutableFlag],
    remove: &[MutableFlag],
    cancel: &CancellationToken,
) -> Result<MutationOutcome, ProviderError> {
    let add: Vec<&str> = add.iter().map(|f| flag_name(*f)).collect();
    let remove: Vec<&str> = remove
        .iter()
        .map(|f| flag_name(*f))
        .filter(|f| !add.contains(f))
        .collect();
    let mut outcomes = Vec::new();
    let groups = group(keys, &mut outcomes);
    let mut guard = adapter.primary.lock().await;
    for g in groups {
        let result = imap_op!(adapter, guard, cancel, retry = false, |s| {
            let Some(present) = select_existing(s, &g).await? else {
                return Ok(g
                    .items
                    .iter()
                    .map(|(k, _)| outcome(k, MutationItemStatus::NotFound))
                    .collect::<Vec<_>>());
            };
            let mut items = Vec::new();
            let mut to_change = Vec::new();
            for (key, uid) in &g.items {
                let Some(flags) = present.get(uid) else {
                    items.push(outcome(key, MutationItemStatus::NotFound));
                    continue;
                };
                let needed = add.iter().any(|f| !has_flag(flags, f))
                    || remove.iter().any(|f| has_flag(flags, f));
                if needed {
                    to_change.push(*uid);
                    items.push(outcome(key, MutationItemStatus::Applied));
                } else {
                    items.push(outcome(key, MutationItemStatus::Noop));
                }
            }
            let set = sequence_set(to_change);
            s.store(&set, true, &add).await?;
            s.store(&set, false, &remove).await?;
            Ok(items)
        });
        match result {
            Ok(items) => outcomes.extend(items),
            Err(e) if e.is_cancelled() => return Err(e),
            Err(e) => outcomes.extend(g.items.iter().map(|(k, _)| failed(k, &e))),
        }
    }
    Ok(MutationOutcome { items: outcomes })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Transfer {
    Move,
    Copy,
}

/// Moves (or copies) messages to `target`.
async fn transfer(
    adapter: &ImapSmtpAdapter,
    guard: &mut Option<ImapSession>,
    keys: &[String],
    target: &MailboxInfo,
    kind: Transfer,
    cancel: &CancellationToken,
) -> Result<MutationOutcome, ProviderError> {
    let mut outcomes = Vec::new();
    for g in group(keys, &mut outcomes) {
        let result = imap_op!(adapter, guard, cancel, retry = false, |s| {
            let Some(present) = select_existing(s, &g).await? else {
                return Ok(g
                    .items
                    .iter()
                    .map(|(k, _)| outcome(k, MutationItemStatus::NotFound))
                    .collect::<Vec<_>>());
            };
            let mut items = Vec::new();
            let mut to_move = Vec::new();
            for (key, uid) in &g.items {
                if !present.contains_key(uid) {
                    items.push(outcome(key, MutationItemStatus::NotFound));
                } else if g.path == target.path {
                    items.push(outcome(key, MutationItemStatus::Noop));
                } else {
                    to_move.push((key.clone(), *uid));
                }
            }
            if to_move.is_empty() {
                return Ok(items);
            }
            let set = sequence_set(to_move.iter().map(|(_, u)| *u));
            let mapping = if kind == Transfer::Copy {
                if !s.caps.uidplus {
                    // Without COPYUID the copy's key would be unknown.
                    items.extend(to_move.iter().map(|(k, _)| {
                        unsupported(k, "The server cannot report where a copy was placed.")
                    }));
                    return Ok(items);
                }
                s.uid_copy(&set, &target.path).await?
            } else if s.caps.r#move {
                s.uid_move(&set, &target.path).await?
            } else if s.caps.uidplus {
                let mapping = s.uid_copy(&set, &target.path).await?;
                // \Deleted + UID EXPUNGE of exactly these UIDs.
                let removed = async {
                    s.store(&set, true, &["\\Deleted"]).await?;
                    s.uid_expunge(&set).await
                }
                .await;
                if let Err(e) = removed {
                    let error = e.into_provider();
                    return Err(OpError::Provider(
                        ProviderError::new(
                            error.category,
                            "The message was copied but not removed from the source folder.",
                        )
                        .with_diagnostic(
                            error
                                .diagnostic
                                .unwrap_or_else(|| "imap:expunge".to_owned()),
                        ),
                    ));
                }
                mapping
            } else {
                items.extend(to_move.iter().map(|(k, _)| {
                    unsupported(
                        k,
                        "The server supports neither MOVE nor UIDPLUS; moving could delete unrelated mail.",
                    )
                }));
                return Ok(items);
            };
            let new_uids: HashMap<u32, u32> = mapping
                .as_ref()
                .map_or_else(HashMap::new, |m| m.map.iter().copied().collect());
            for (key, uid) in to_move {
                let mut item = outcome(&key, MutationItemStatus::Applied);
                item.new_mailbox_key = Some(target.key.clone());
                // Without COPYUID the new key is unknown; the engine reconciles on the next sync.
                if let (Some(m), Some(new_uid)) = (&mapping, new_uids.get(&uid)) {
                    item.new_key = Some(message_key(&target.path, m.uid_validity, *new_uid));
                }
                items.push(item);
            }
            Ok(items)
        });
        match result {
            Ok(items) => outcomes.extend(items),
            Err(e) if e.is_cancelled() => return Err(e),
            Err(e) => outcomes.extend(g.items.iter().map(|(k, _)| failed(k, &e))),
        }
    }
    Ok(MutationOutcome { items: outcomes })
}

/* ------------------------------------------------------------------ drafts */

pub(crate) async fn save_draft(
    adapter: &ImapSmtpAdapter,
    request: SaveDraftRequest,
    cancel: &CancellationToken,
) -> Result<SavedDraft, ProviderError> {
    if !offtray_contracts::provider::ProviderAdapter::capabilities(adapter).server_drafts {
        return Err(ProviderError::unsupported(
            "This account cannot keep drafts on the server safely.",
        )
        .with_diagnostic("drafts:unsupported"));
    }
    let mut guard = adapter.primary.lock().await;
    let list = adapter.mailboxes(&mut guard, cancel).await?;
    let Some(drafts) = find_role(&list, MailboxRole::Drafts).cloned() else {
        return Err(
            ProviderError::unsupported("This account has no drafts folder.")
                .with_diagnostic("drafts:none"),
        );
    };
    let raw = request.raw.clone();
    let key = imap_op!(adapter, guard, cancel, retry = false, |s| {
        let appended = s.append(&drafts.path, &["\\Draft", "\\Seen"], &raw).await?;
        if let Some((uv, uid)) = appended {
            return Ok(message_key(&drafts.path, uv, uid));
        }
        // No APPENDUID (no UIDPLUS): locate the draft by its Message-ID.
        let status = s.examine(&drafts.path).await?;
        let found = match message_id_of(&raw) {
            Some(id) => {
                let quoted = crate::imap::quote(&id)?;
                s.uid_search(&format!("HEADER Message-ID {quoted}")).await?
            }
            None => Vec::new(),
        };
        found.iter().max().map_or_else(
            || {
                Err(OpError::Provider(
                    ProviderError::ambiguous("The draft was saved but could not be located.")
                        .with_diagnostic("drafts:unlocated"),
                ))
            },
            |uid| Ok(message_key(&drafts.path, status.uid_validity, *uid)),
        )
    })?;
    drop(guard);
    if let Some(old) = request.replace_key.filter(|old| *old != key)
        && let Err(e) = delete_draft(adapter, &old, cancel).await
    {
        if e.is_cancelled() {
            return Err(e);
        }
        tracing::warn!(
            operation = "save_draft",
            category = e.category.as_str(),
            "replaced draft not removed"
        );
    }
    Ok(SavedDraft { key })
}

pub(crate) async fn delete_draft(
    adapter: &ImapSmtpAdapter,
    key: &str,
    cancel: &CancellationToken,
) -> Result<(), ProviderError> {
    let Ok(loc) = parse_message_key(key) else {
        return Ok(()); // unknown key: nothing to delete
    };
    let mut guard = adapter.primary.lock().await;
    let list = adapter.mailboxes(&mut guard, cancel).await?;
    let drafts = find_role(&list, MailboxRole::Drafts).map(|m| m.path.clone());
    let trash = find_role(&list, MailboxRole::Trash).cloned();
    imap_op!(adapter, guard, cancel, retry = false, |s| {
        let status = match s.select(&loc.path).await {
            Ok(st) => st,
            Err(OpError::Provider(e)) if e.category == ErrorCategory::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if status.uid_validity != loc.uid_validity {
            return Ok(());
        }
        let found = s.fetch_flags(&loc.uid.to_string(), None).await?;
        let Some((_, flags)) = found.into_iter().find(|(u, _)| *u == loc.uid) else {
            return Ok(());
        };
        let is_draft = drafts.as_deref() == Some(loc.path.as_str()) || has_flag(&flags, "\\Draft");
        if !is_draft {
            return Err(OpError::Provider(
                ProviderError::conflict("Refusing to delete a message that is not a draft.")
                    .with_diagnostic("draft:not-a-draft"),
            ));
        }
        let set = loc.uid.to_string();
        if s.caps.uidplus {
            // \Deleted + UID EXPUNGE of exactly this UID.
            s.store(&set, true, &["\\Deleted"]).await?;
            return s.uid_expunge(&set).await;
        }
        if s.caps.r#move
            && let Some(trash) = trash.as_ref().filter(|t| t.path != loc.path)
        {
            s.uid_move(&set, &trash.path).await?;
            return Ok(());
        }
        Err(OpError::Provider(
            ProviderError::unsupported("The server cannot remove a single message safely.")
                .with_diagnostic("imap:no-uidplus"),
        ))
    })
}

/// Appends the Sent copy once. Never fails: the message was accepted.
pub(crate) async fn append_sent_copy(
    adapter: &ImapSmtpAdapter,
    raw: &[u8],
    cancel: &CancellationToken,
) -> bool {
    let mut guard = adapter.primary.lock().await;
    let list = match adapter.mailboxes(&mut guard, cancel).await {
        Ok(l) => l,
        Err(e) => {
            tracing::warn!(
                operation = "sent_copy",
                category = e.category.as_str(),
                "sent copy failed"
            );
            return false;
        }
    };
    let Some(sent) = find_role(&list, MailboxRole::Sent).cloned() else {
        tracing::warn!(operation = "sent_copy", "no sent folder");
        return false;
    };
    let result = imap_op!(adapter, guard, cancel, retry = false, |s| s
        .append(&sent.path, &["\\Seen"], raw)
        .await);
    match result {
        Ok(_) => true,
        Err(e) => {
            tracing::warn!(
                operation = "sent_copy",
                category = e.category.as_str(),
                "sent copy failed"
            );
            false
        }
    }
}
