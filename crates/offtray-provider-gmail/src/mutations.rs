//! Mutations as label changes. Never `messages.delete` or `batchDelete`
//! (the permanent-delete scope is not even requested).
//!
//! | mutation | add | remove |
//! | --- | --- | --- |
//! | `set_flags` seen / unseen | / `UNREAD` | `UNREAD` / |
//! | `set_flags` flagged / unflagged | `STARRED` / | / `STARRED` |
//! | `archive` | | `INBOX` |
//! | `restore_to_inbox` | `INBOX` | `SPAM`, `TRASH` |
//! | `trash` | `TRASH` | `INBOX`, `SPAM` |
//! | `spam` | `SPAM` | `INBOX`, `TRASH` |
//! | `move` to `INBOX` / `TRASH` / `SPAM` | as restore / trash / spam | |
//! | `move` to another label | target | `INBOX`, `SPAM`, `TRASH` |
//! | `add_mailbox` | target | |
//! | `remove_mailbox` | | target |
//!
//! Other labels (user labels, categories, `IMPORTANT`, hidden system labels)
//! are never touched, so `move` keeps them. `SENT` and `DRAFT` are never a
//! target (Gmail sets them itself); `TRASH` and `SPAM` are targets of
//! `move`, `trash` and `spam` only. Each key's current labels are read first
//! (`format=minimal`) so outcomes are exact (`applied`, `noop`,
//! `not_found`); changes go out as `messages.modify` for fewer than ten
//! messages and as `messages.batchModify` in chunks of at most 1000 ids
//! otherwise (whichever costs fewer quota units).

use std::collections::{BTreeMap, BTreeSet};

use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, MutableFlag, MutationItemOutcome, MutationItemStatus, MutationOutcome,
    OutcomeError, ProviderError, ProviderMutation,
};
use tracing::debug;

use crate::adapter::Inner;
use crate::api::{Format, is_gmail_id};
use crate::labels::{INBOX, SENT, SPAM, TRASH};
use crate::message::{DRAFT, STARRED, UNREAD};

/// Largest `batchModify` request (Gmail's documented limit).
pub(crate) const BATCH_LIMIT: usize = 1000;
/// Below this many changed messages, single `modify` calls are cheaper (5 units each vs 50).
const BATCH_THRESHOLD: usize = 10;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Plan {
    add: Vec<String>,
    remove: Vec<String>,
}

impl Plan {
    fn new(add: &[&str], remove: &[&str]) -> Self {
        Self {
            add: add.iter().map(|s| (*s).to_owned()).collect(),
            remove: remove
                .iter()
                .filter(|r| !add.contains(r))
                .map(|s| (*s).to_owned())
                .collect(),
        }
    }

    fn needed(&self, labels: &[String]) -> bool {
        self.add.iter().any(|l| !labels.contains(l))
            || self.remove.iter().any(|l| labels.contains(l))
    }
}

fn restore() -> Plan {
    Plan::new(&[INBOX], &[SPAM, TRASH])
}

fn trash() -> Plan {
    Plan::new(&[TRASH], &[INBOX, SPAM])
}

fn spam() -> Plan {
    Plan::new(&[SPAM], &[INBOX, TRASH])
}

fn flags_plan(add: &[MutableFlag], remove: &[MutableFlag]) -> Plan {
    let mut plan = Plan::default();
    let both = |f: &MutableFlag| add.contains(f) && remove.contains(f);
    for f in add.iter().filter(|f| !both(f)) {
        match f {
            MutableFlag::Seen => plan.remove.push(UNREAD.to_owned()),
            MutableFlag::Flagged => plan.add.push(STARRED.to_owned()),
        }
    }
    for f in remove.iter().filter(|f| !both(f)) {
        match f {
            MutableFlag::Seen => plan.add.push(UNREAD.to_owned()),
            MutableFlag::Flagged => plan.remove.push(STARRED.to_owned()),
        }
    }
    plan.add.sort();
    plan.add.dedup();
    plan.remove.sort();
    plan.remove.dedup();
    plan
}

fn unknown_target() -> ProviderError {
    ProviderError::not_found("The target label does not exist in Gmail.")
        .with_diagnostic("mutate:target")
}

fn protected_target(what: &str) -> ProviderError {
    ProviderError::permanent(format!("Gmail does not allow this label to be {what}."))
        .with_diagnostic("mutate:protected-label")
}

async fn target(
    inner: &Inner,
    key: &str,
    cancel: &CancellationToken,
) -> Result<String, ProviderError> {
    if !is_gmail_id(key) {
        return Err(unknown_target());
    }
    let labels = inner.labels_with(key, cancel).await?;
    if labels.listed.contains(key) {
        Ok(key.to_owned())
    } else {
        Err(unknown_target())
    }
}

async fn plan(
    inner: &Inner,
    mutation: &ProviderMutation,
    cancel: &CancellationToken,
) -> Result<Plan, ProviderError> {
    Ok(match mutation {
        ProviderMutation::SetFlags { add, remove, .. } => flags_plan(add, remove),
        ProviderMutation::Archive { .. } => Plan::new(&[], &[INBOX]),
        ProviderMutation::RestoreToInbox { .. } => restore(),
        ProviderMutation::Trash { .. } => trash(),
        ProviderMutation::Spam { .. } => spam(),
        ProviderMutation::Move { to_mailbox_key, .. } => {
            let t = target(inner, to_mailbox_key, cancel).await?;
            match t.as_str() {
                INBOX => restore(),
                TRASH => trash(),
                SPAM => spam(),
                SENT | DRAFT => return Err(protected_target("set by a client")),
                other => Plan::new(&[other], &[INBOX, SPAM, TRASH]),
            }
        }
        ProviderMutation::AddMailbox { mailbox_key, .. } => {
            let t = target(inner, mailbox_key, cancel).await?;
            if [SENT, DRAFT, TRASH, SPAM].contains(&t.as_str()) {
                return Err(protected_target("added this way (use trash or spam)"));
            }
            Plan::new(&[t.as_str()], &[])
        }
        ProviderMutation::RemoveMailbox { mailbox_key, .. } => {
            let t = target(inner, mailbox_key, cancel).await?;
            if [SENT, DRAFT, TRASH, SPAM].contains(&t.as_str()) {
                return Err(protected_target("removed this way (use restore to inbox)"));
            }
            Plan::new(&[], &[t.as_str()])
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

fn failed(e: &ProviderError) -> (MutationItemStatus, Option<OutcomeError>) {
    (
        MutationItemStatus::Failed,
        Some(OutcomeError {
            category: e.category,
            message: e.message.clone(),
        }),
    )
}

type Status = (MutationItemStatus, Option<OutcomeError>);

#[allow(clippy::too_many_lines)] // read, then apply per item or in batches
pub(crate) async fn mutate(
    inner: &Inner,
    mutation: &ProviderMutation,
    cancel: &CancellationToken,
) -> Result<MutationOutcome, ProviderError> {
    let plan = plan(inner, mutation, cancel).await?;
    let keys = mutation.keys();
    let mut unique: Vec<String> = Vec::new();
    let mut seen = BTreeSet::new();
    for k in keys {
        if is_gmail_id(k) && seen.insert(k.clone()) {
            unique.push(k.clone());
        }
    }
    // Current state of every message: existence and labels.
    let current = inner.api.get_many(&unique, Format::Minimal, cancel).await?;
    let mut status: BTreeMap<String, Status> = BTreeMap::new();
    let mut to_apply = Vec::new();
    for (id, found) in unique.iter().zip(current) {
        match found {
            None => {
                status.insert(id.clone(), (MutationItemStatus::NotFound, None));
            }
            Some(m) if plan.needed(&m.label_ids) => to_apply.push(id.clone()),
            Some(_) => {
                status.insert(id.clone(), (MutationItemStatus::Noop, None));
            }
        }
    }

    let mut applied_any = false;
    if to_apply.len() < BATCH_THRESHOLD {
        for id in &to_apply {
            match inner.api.modify(id, &plan.add, &plan.remove, cancel).await {
                Ok(true) => {
                    applied_any = true;
                    status.insert(id.clone(), (MutationItemStatus::Applied, None));
                }
                Ok(false) => {
                    status.insert(id.clone(), (MutationItemStatus::NotFound, None));
                }
                Err(e) if e.is_cancelled() || (!applied_any && whole_request(&e)) => return Err(e),
                Err(e) => {
                    status.insert(id.clone(), failed(&e));
                }
            }
        }
    } else {
        for chunk in to_apply.chunks(BATCH_LIMIT) {
            match inner
                .api
                .batch_modify(chunk, &plan.add, &plan.remove, cancel)
                .await
            {
                Ok(()) => {
                    applied_any = true;
                    for id in chunk {
                        status.insert(id.clone(), (MutationItemStatus::Applied, None));
                    }
                }
                Err(e) if e.category == ErrorCategory::NotFound && !e.is_cancelled() => {
                    // A message vanished since it was read: per-item outcomes.
                    for id in chunk {
                        let s = match inner.api.modify(id, &plan.add, &plan.remove, cancel).await {
                            Ok(true) => {
                                applied_any = true;
                                (MutationItemStatus::Applied, None)
                            }
                            Ok(false) => (MutationItemStatus::NotFound, None),
                            Err(e) if e.is_cancelled() => return Err(e),
                            Err(e) => failed(&e),
                        };
                        status.insert(id.clone(), s);
                    }
                }
                Err(e) if e.is_cancelled() || (!applied_any && whole_request(&e)) => return Err(e),
                Err(e) => {
                    for id in chunk {
                        status.insert(id.clone(), failed(&e));
                    }
                }
            }
        }
    }

    let items = keys
        .iter()
        .map(|k| {
            let (s, error) = status
                .get(k)
                .cloned()
                .unwrap_or((MutationItemStatus::NotFound, None));
            MutationItemOutcome {
                key: k.clone(),
                status: s,
                new_key: None,
                new_mailbox_key: None,
                error,
            }
        })
        .collect::<Vec<_>>();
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
    fn flag_plans() {
        assert_eq!(
            flags_plan(&[MutableFlag::Seen, MutableFlag::Flagged], &[]),
            Plan {
                add: vec!["STARRED".to_owned()],
                remove: vec!["UNREAD".to_owned()]
            }
        );
        assert_eq!(
            flags_plan(&[], &[MutableFlag::Seen, MutableFlag::Flagged]),
            Plan {
                add: vec!["UNREAD".to_owned()],
                remove: vec!["STARRED".to_owned()]
            }
        );
        assert_eq!(
            flags_plan(&[MutableFlag::Seen], &[MutableFlag::Seen]),
            Plan::default()
        );
        let p = trash();
        assert!(p.needed(&["INBOX".to_owned()]));
        assert!(!p.needed(&["TRASH".to_owned(), "Label_1".to_owned()]));
    }
}
