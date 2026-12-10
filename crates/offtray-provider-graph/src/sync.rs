//! Pull-based sync over per-folder message delta queries.
//!
//! Every call lists the folders (`mailFolders/delta`, a fresh listing) and
//! announces mailbox changes against the fingerprints in the cursor
//! (removals, then upserts, parents first). Then it works through the
//! folders in sync order (Inbox, Sent, Drafts, Archive, user folders, Junk,
//! Deleted Items) within the batch budget and a per-call request bound:
//!
//! - A folder's first round starts with `GET mailFolders/{id}/messages/delta`
//!   (`$select`, and `$filter=receivedDateTime ge <since>` when the initial
//!   sync is bounded). Later rounds follow the stored `@odata.deltaLink`.
//! - `@odata.nextLink` pages continue the round; the `deltaLink` that ends
//!   it is stored in the cursor and is therefore persisted by the engine
//!   only together with the batch that reported the round's last change.
//! - A page is requested with `Prefer: odata.maxpagesize` equal to the
//!   remaining budget, so a page normally fits; when Graph sends more, the
//!   cursor records how many items of the page were reported and the next
//!   call requests the same page (same size) and skips them.
//! - `@removed` items become `message_remove`; other items `message_upsert`.
//!   Items received before `since` are not reported.
//! - Links are followed only after they were checked against the Graph
//!   origin and the delta resource. A `410` or a sync-state error is
//!   `invalid_cursor`: the engine starts a full sync, which reconciles.
//! - A filtered first round that returns Graph's documented maximum of
//!   5,000 messages may have been cut short: the folder restarts without
//!   the filter (already reported messages are upserted again, harmlessly).
//!
//! When no folder has a round pending at the start of a call, a new round
//! starts for every folder. `more` is false once every folder finished its
//! round in this call or earlier.

use offtray_contracts::ErrorCategory;
use offtray_contracts::Instant;
use offtray_contracts::domain::SyncProgress;
use offtray_contracts::provider::{
    CancellationToken, ProviderError, SyncBatch, SyncChange, SyncRequest,
};
use serde_json::Value;
use tracing::debug;

use crate::adapter::Inner;
use crate::api::{LinkKind, MessageJson, is_graph_id};
use crate::cursor::{Cursor, FolderState};
use crate::folders::{FolderSnapshot, is_removed};
use crate::message::{message_key, received, to_provider};

fn unusable_link() -> ProviderError {
    ProviderError::transient("Microsoft Graph sent an unusable sync link.")
        .with_diagnostic("sync:link")
}

fn stored_link_invalid() -> ProviderError {
    ProviderError::invalid_cursor("The sync position is not valid; a full sync is needed.")
        .with_diagnostic("cursor:link")
}

/// `since` floored to whole seconds, in the form Graph's filter accepts.
fn filter_time(ms: i64) -> Option<String> {
    let floored = Instant::from_millis(ms.div_euclid(1000) * 1000).ok()?;
    Some(floored.to_string().replace(".000Z", "Z"))
}

/// Announces mailbox changes (at most `limit` in `changes`). True when every
/// change fit.
fn announce(
    cursor: &mut Cursor,
    snapshot: &FolderSnapshot,
    limit: usize,
    changes: &mut Vec<SyncChange>,
) -> bool {
    let gone: Vec<String> = cursor
        .mb
        .keys()
        .filter(|k| !snapshot.contains(k))
        .cloned()
        .collect();
    for key in gone {
        if changes.len() >= limit {
            return false;
        }
        cursor.mb.remove(&key);
        cursor.f.remove(&key);
        changes.push(SyncChange::MailboxRemove { mailbox_key: key });
    }
    // `snapshot.mailboxes` lists parents before children.
    for m in &snapshot.mailboxes {
        let Some(fp) = snapshot.fingerprints.get(&m.key).copied() else {
            continue;
        };
        if cursor.mb.get(&m.key) == Some(&fp) {
            continue;
        }
        if changes.len() >= limit {
            return false;
        }
        cursor.mb.insert(m.key.clone(), fp);
        changes.push(SyncChange::MailboxUpsert { mailbox: m.clone() });
    }
    true
}

/// The change for one delta item; `None` for items not reported.
fn item_change(folder: &str, item: &Value, since: Option<i64>) -> Option<SyncChange> {
    if is_removed(item) {
        let id = item.get("id")?.as_str()?;
        return is_graph_id(id).then(|| SyncChange::MessageRemove {
            key: message_key(folder, id),
        });
    }
    let m: MessageJson = serde_json::from_value(item.clone()).ok()?;
    if let Some(s) = since
        && received(&m).is_none_or(|r| r.as_millis() < s)
    {
        return None;
    }
    to_provider(folder, &m).map(|message| SyncChange::MessageUpsert {
        message: Box::new(message),
    })
}

/// True for failures after which the changes collected so far can still be
/// returned (the cursor reflects exactly what was reported).
fn retryable(e: &ProviderError) -> bool {
    !e.is_cancelled()
        && matches!(
            e.category,
            ErrorCategory::RateLimited | ErrorCategory::Transient
        )
}

enum Step {
    /// The folder finished its round.
    Done,
    /// Budget or request bound reached; the call ends.
    Stopped,
    /// Graph no longer has the folder; its state is dropped.
    Gone,
}

/// State of one sync call.
struct Pass {
    /// Most changes in the batch.
    limit: usize,
    requests: usize,
    max_requests: usize,
    /// The cursor's initial-sync lower bound.
    since: Option<i64>,
    /// The call started during the initial sync.
    initial: bool,
    /// Messages reported in the initial sync so far.
    done: u64,
    changes: Vec<SyncChange>,
}

/// Works through one folder's round until it is done or the call must stop.
#[allow(clippy::too_many_lines)] // one round of one folder reads best in one place
async fn sync_folder(
    inner: &Inner,
    folder: &str,
    state: &mut FolderState,
    pass: &mut Pass,
    cancel: &CancellationToken,
) -> Result<Step, ProviderError> {
    let max_page = inner.runtime.max_page_size.clamp(1, 1000);
    loop {
        let remaining = pass.limit.saturating_sub(pass.changes.len());
        if remaining == 0 || pass.requests >= pass.max_requests {
            return Ok(Step::Stopped);
        }
        let page_size = if state.s > 0 {
            usize::try_from(state.z).unwrap_or(max_page).clamp(1, 1000)
        } else {
            remaining.min(max_page)
        };
        let target = match &state.l {
            Some(l) => Some(
                inner
                    .api
                    .checked_link(l, LinkKind::Messages)
                    .ok_or_else(stored_link_invalid)?,
            ),
            None => None,
        };
        let filter = if state.l.is_none() && !state.nf {
            pass.since.and_then(filter_time)
        } else {
            None
        };
        pass.requests += 1;
        let page = match inner
            .api
            .messages_page(folder, target, filter.as_deref(), page_size, cancel)
            .await
        {
            Ok(p) => p,
            Err(e) if e.category == ErrorCategory::NotFound && !e.is_cancelled() => {
                return Ok(Step::Gone);
            }
            Err(e) if retryable(&e) && !pass.changes.is_empty() => return Ok(Step::Stopped),
            Err(e) => return Err(e),
        };
        if state.l.is_none() && state.s == 0 {
            state.fl = filter.is_some();
            state.n = filter.is_some().then_some(0);
        }
        let start = usize::try_from(state.s).unwrap_or(usize::MAX);
        let mut consumed = start.min(page.value.len());
        for item in page.value.iter().skip(start) {
            if pass.changes.len() >= pass.limit {
                break;
            }
            consumed += 1;
            if state.fl {
                state.n = Some(state.n.unwrap_or(0).saturating_add(1));
            }
            if let Some(change) = item_change(folder, item, pass.since) {
                if pass.initial && matches!(change, SyncChange::MessageUpsert { .. }) {
                    pass.done = pass.done.saturating_add(1);
                }
                pass.changes.push(change);
            }
        }
        if consumed < page.value.len() {
            state.s = u32::try_from(consumed).unwrap_or(u32::MAX);
            state.z = u32::try_from(page_size).unwrap_or(u32::MAX);
            return Ok(Step::Stopped);
        }
        state.s = 0;
        state.z = 0;
        match (page.next_link, page.delta_link) {
            (Some(next), _) => {
                if inner.api.checked_link(&next, LinkKind::Messages).is_none() {
                    return Err(unusable_link());
                }
                state.l = Some(next);
            }
            (None, Some(delta)) => {
                if inner.api.checked_link(&delta, LinkKind::Messages).is_none() {
                    return Err(unusable_link());
                }
                if state.fl && state.n.unwrap_or(0) >= inner.runtime.filtered_round_cap {
                    debug!(
                        op = "sync",
                        "filtered round hit the cap; restarting unfiltered"
                    );
                    *state = FolderState {
                        p: true,
                        nf: true,
                        ..FolderState::default()
                    };
                    continue;
                }
                state.l = Some(delta);
                state.p = false;
                state.fl = false;
                state.n = None;
                return Ok(Step::Done);
            }
            (None, None) => {
                return Err(ProviderError::transient(
                    "Microsoft Graph sent an unreadable response.",
                )
                .with_diagnostic("sync:no-link"));
            }
        }
    }
}

pub(crate) async fn sync(
    inner: &Inner,
    request: SyncRequest,
    cancel: &CancellationToken,
) -> Result<SyncBatch, ProviderError> {
    let limit = request.batch_size.clamp(1, 1000);
    let mut cursor = match request.cursor.as_deref() {
        Some(text) => Cursor::decode(text, &inner.endpoints.graph)?,
        None => Cursor::new(request.since.map(Instant::as_millis)),
    };
    let (snapshot, requests) = inner.fetch_folders(cancel).await?;
    let mut pass = Pass {
        limit,
        requests,
        max_requests: inner.runtime.max_requests_per_sync.max(requests + 1),
        since: cursor.since,
        initial: cursor.initial,
        done: cursor.done,
        changes: Vec::new(),
    };
    let mut more = true;
    if announce(&mut cursor, &snapshot, limit, &mut pass.changes) {
        let order = snapshot.sync_order();
        cursor.f.retain(|id, _| snapshot.contains(id));
        for id in &order {
            cursor.f.entry(id.clone()).or_insert_with(|| FolderState {
                p: true,
                ..FolderState::default()
            });
        }
        if !cursor.f.values().any(|s| s.p) {
            for s in cursor.f.values_mut() {
                s.p = true;
            }
        }
        let mut stopped = false;
        for id in &order {
            let Some(state) = cursor.f.get_mut(id) else {
                continue;
            };
            if !state.p {
                continue;
            }
            match sync_folder(inner, id, state, &mut pass, cancel).await? {
                Step::Done => {}
                Step::Gone => {
                    // Announced as removed by the next call's listing.
                    cursor.f.remove(id);
                }
                Step::Stopped => {
                    stopped = true;
                    break;
                }
            }
        }
        cursor.done = pass.done;
        more = stopped || cursor.f.values().any(|s| s.p);
    }
    let initial = pass.initial;
    if !more {
        cursor.initial = false;
    }
    let progress = initial.then(|| SyncProgress {
        done: cursor.done,
        total: (!more).then_some(cursor.done),
    });
    debug!(
        op = "sync",
        initial,
        changes = pass.changes.len(),
        requests = pass.requests,
        more,
        "sync batch"
    );
    Ok(SyncBatch {
        changes: pass.changes,
        cursor: cursor.encode(),
        progress,
        more,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_time_is_whole_seconds() {
        assert_eq!(
            filter_time(1_768_478_400_999).as_deref(),
            Some("2026-01-15T12:00:00Z")
        );
    }

    #[test]
    fn removed_items_and_old_items() {
        let removed = serde_json::json!({ "id": "AAMk=", "@removed": { "reason": "deleted" } });
        assert!(matches!(
            item_change("F=", &removed, None),
            Some(SyncChange::MessageRemove { key }) if key == "F=~AAMk="
        ));
        let old = serde_json::json!({ "id": "AAMk=", "receivedDateTime": "2026-01-15T12:00:00Z" });
        assert!(item_change("F=", &old, Some(1_768_478_400_001)).is_none());
        assert!(matches!(
            item_change("F=", &old, Some(1_768_478_400_000)),
            Some(SyncChange::MessageUpsert { .. })
        ));
    }
}
