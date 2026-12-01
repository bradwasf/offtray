//! Pull-based sync.
//!
//! Every call first lists labels (1 quota unit) and announces mailbox
//! changes against the fingerprints in the cursor (removals, then upserts,
//! parents first). Then:
//!
//! - **Initial** (`cursor.init` present): one `messages.list` page (newest
//!   first, spam and trash included, `after:` for `since`), metadata fetched
//!   in parallel within the in-flight bound, one upsert per message. The
//!   cursor carries the next page token and the baseline history id that
//!   was recorded from `users.getProfile` *before* the first page was
//!   listed; when the last page is done, sync continues with history from
//!   that baseline, so mail that arrived meanwhile is reported.
//! - **Incremental**: `history.list` after the cursor's history id. Items
//!   (one per message per record) are grouped per message; the current
//!   state is fetched once per message: added => upsert, deleted or gone =>
//!   remove, label changes => `message_mailboxes` delta for listed labels
//!   plus `message_flags` when `UNREAD`, `STARRED` or `DRAFT` changed. The
//!   cursor keeps how many items of the page were reported (`skip`), so a
//!   call that stops mid-page resumes exactly there; the new history id is
//!   stored only in the cursor of the batch that reported the last item.
//!
//! A message carrying a label id the last listing did not know makes the
//! call re-list labels once; new mailboxes are then announced first and the
//! messages are reported by the next call.

use std::collections::{BTreeMap, BTreeSet};

use offtray_contracts::domain::SyncProgress;
use offtray_contracts::provider::{
    CancellationToken, ProviderError, SyncBatch, SyncChange, SyncRequest,
};
use tracing::debug;

use crate::adapter::{Inner, LabelSnapshot};
use crate::api::{Format, HistoryRecord, is_gmail_id};
use crate::cursor::{Cursor, Initial};
use crate::labels::fingerprint;
use crate::message::{DRAFT, GmailMessage, STARRED, UNREAD, flags_of, to_provider};

/// History records requested per call.
const HISTORY_PAGE: usize = 100;
/// History pages read in one call when they yield no change.
const MAX_EMPTY_PAGES: usize = 3;

fn unreadable(what: &str) -> ProviderError {
    ProviderError::transient("Gmail sent an unreadable response.")
        .with_diagnostic(format!("sync:{what}"))
}

fn parse_history_id(value: Option<&str>) -> Result<u64, ProviderError> {
    value
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|h| *h > 0)
        .ok_or_else(|| unreadable("history-id"))
}

/// Announces mailbox changes (at most `limit` in `changes`). True when every
/// change fit.
fn announce(
    cursor: &mut Cursor,
    labels: &LabelSnapshot,
    limit: usize,
    changes: &mut Vec<SyncChange>,
) -> bool {
    let gone: Vec<String> = cursor
        .labels
        .keys()
        .filter(|k| !labels.listed.contains(*k))
        .cloned()
        .collect();
    for key in gone {
        if changes.len() >= limit {
            return false;
        }
        cursor.labels.remove(&key);
        changes.push(SyncChange::MailboxRemove { mailbox_key: key });
    }
    let mut ordered: Vec<_> = labels.mailboxes.iter().collect();
    ordered.sort_by(|a, b| {
        a.path
            .len()
            .cmp(&b.path.len())
            .then_with(|| a.key.cmp(&b.key))
    });
    for m in ordered {
        let fp = fingerprint(m);
        if cursor.labels.get(&m.key) == Some(&fp) {
            continue;
        }
        if changes.len() >= limit {
            return false;
        }
        cursor.labels.insert(m.key.clone(), fp);
        changes.push(SyncChange::MailboxUpsert { mailbox: m.clone() });
    }
    true
}

/// True when a fetched message carries a label id the listing did not have.
fn has_unknown_label<'a>(
    messages: impl IntoIterator<Item = &'a GmailMessage>,
    labels: &LabelSnapshot,
) -> bool {
    messages
        .into_iter()
        .any(|m| m.label_ids.iter().any(|l| !labels.all.contains(l)))
}

/// When fetched messages reference unknown labels: re-list once. Returns
/// `Some(changes)` when new mailboxes must be announced before the messages.
async fn relist_if_needed<'a>(
    inner: &Inner,
    cursor: &mut Cursor,
    labels: &mut LabelSnapshot,
    messages: impl IntoIterator<Item = &'a GmailMessage>,
    limit: usize,
    changes: &mut Vec<SyncChange>,
    cancel: &CancellationToken,
) -> Result<bool, ProviderError> {
    if !has_unknown_label(messages, labels) {
        return Ok(false);
    }
    *labels = inner.fetch_labels(cancel).await?;
    let before = changes.len();
    announce(cursor, labels, limit, changes);
    Ok(changes.len() > before)
}

pub(crate) async fn sync(
    inner: &Inner,
    request: SyncRequest,
    cancel: &CancellationToken,
) -> Result<SyncBatch, ProviderError> {
    let budget = request.batch_size.clamp(1, 1000);
    let mut cursor = if let Some(text) = request.cursor.as_deref() {
        Cursor::decode(text)?
    } else {
        // Baseline first, before anything is listed.
        let profile = inner.api.profile(cancel).await?;
        Cursor {
            h: parse_history_id(profile.history_id.as_deref())?,
            init: Some(Initial {
                page: None,
                since: request.since.map(offtray_contracts::Instant::as_millis),
                done: 0,
                total: None,
            }),
            skip: 0,
            labels: BTreeMap::new(),
            fin: None,
        }
    };
    let initial = cursor.init.is_some();
    let mut progress = match (&cursor.init, cursor.fin) {
        (Some(i), _) => Some(SyncProgress {
            done: i.done,
            total: i.total,
        }),
        (None, Some(n)) => Some(SyncProgress {
            done: n,
            total: Some(n),
        }),
        (None, None) => None,
    };
    let mut changes = Vec::new();
    let mut labels = inner.fetch_labels(cancel).await?;
    let mut more = true;
    if announce(&mut cursor, &labels, budget, &mut changes) && changes.len() < budget {
        if initial {
            if let Some(p) = initial_step(
                inner,
                &mut cursor,
                &mut labels,
                budget,
                &mut changes,
                cancel,
            )
            .await?
            {
                progress = Some(p);
            }
        } else {
            more = incremental_step(
                inner,
                &mut cursor,
                &mut labels,
                budget,
                &mut changes,
                cancel,
            )
            .await?;
            if !more {
                cursor.fin = None;
            }
        }
    }
    debug!(
        op = "sync",
        initial,
        changes = changes.len(),
        more,
        "sync batch"
    );
    Ok(SyncBatch {
        changes,
        cursor: cursor.encode(),
        progress,
        more,
    })
}

async fn initial_step(
    inner: &Inner,
    cursor: &mut Cursor,
    labels: &mut LabelSnapshot,
    budget: usize,
    changes: &mut Vec<SyncChange>,
    cancel: &CancellationToken,
) -> Result<Option<SyncProgress>, ProviderError> {
    let Some(init) = cursor.init.clone() else {
        return Ok(None);
    };
    let remaining = budget - changes.len();
    let max = remaining.min(inner.runtime.initial_page_size).max(1);
    let q = init
        .since
        .map(|ms| format!("after:{}", (ms.div_euclid(1000) - 1).max(0)));
    let page = inner
        .api
        .list_messages(q, init.page.as_deref(), max, true, cancel)
        .await?;
    let ids: Vec<String> = page
        .messages
        .iter()
        .map(|m| m.id.clone())
        .filter(|id| is_gmail_id(id))
        .collect();
    let fetched = inner.api.get_many(&ids, Format::Metadata, cancel).await?;
    let present: Vec<&GmailMessage> = fetched.iter().flatten().collect();
    if relist_if_needed(
        inner,
        cursor,
        labels,
        present.iter().copied(),
        budget,
        changes,
        cancel,
    )
    .await?
    {
        return Ok(None);
    }
    let mut reported = 0u64;
    for m in present {
        let message = to_provider(m, &labels.listed);
        if init
            .since
            .is_some_and(|s| message.received_at.as_millis() < s)
        {
            continue;
        }
        changes.push(SyncChange::MessageUpsert {
            message: Box::new(message),
        });
        reported += 1;
    }
    let done = init.done + reported;
    let total = init
        .total
        .or(page.result_size_estimate)
        .map(|t| t.max(done));
    match page.next_page_token {
        // An empty page that repeats its own token would never end.
        Some(token)
            if !(page.messages.is_empty() && init.page.as_deref() == Some(token.as_str())) =>
        {
            if token.is_empty()
                || token.len() > 2048
                || !token.bytes().all(|b| b.is_ascii_graphic())
            {
                return Err(unreadable("page-token"));
            }
            cursor.init = Some(Initial {
                page: Some(token),
                since: init.since,
                done,
                total,
            });
            Ok(Some(SyncProgress { done, total }))
        }
        _ => {
            // Listing complete: continue with history from the baseline.
            cursor.init = None;
            cursor.skip = 0;
            cursor.fin = Some(done);
            Ok(Some(SyncProgress {
                done,
                total: Some(done),
            }))
        }
    }
}

/// One history item.
#[derive(Debug, Clone)]
enum Item {
    Added(String),
    Deleted(String),
    Labels(String, Vec<String>),
}

impl Item {
    fn id(&self) -> &str {
        match self {
            Self::Added(id) | Self::Deleted(id) | Self::Labels(id, _) => id,
        }
    }
}

fn flatten(records: &[HistoryRecord]) -> Vec<Item> {
    let mut items = Vec::new();
    for r in records {
        for m in &r.messages_added {
            items.push(Item::Added(m.message.id.clone()));
        }
        for m in &r.messages_deleted {
            items.push(Item::Deleted(m.message.id.clone()));
        }
        for l in r.labels_added.iter().chain(&r.labels_removed) {
            items.push(Item::Labels(l.message.id.clone(), l.label_ids.clone()));
        }
    }
    items
}

#[derive(Debug, Default)]
struct Group {
    added: bool,
    deleted: bool,
    touched: BTreeSet<String>,
}

/// Changes for one label-only group, given the message's current state.
fn label_changes(
    key: &str,
    message: &GmailMessage,
    touched: &BTreeSet<String>,
    labels: &LabelSnapshot,
    spare: &mut usize,
) -> Vec<SyncChange> {
    let mut add = Vec::new();
    let mut remove = Vec::new();
    for l in touched.iter().filter(|l| labels.listed.contains(*l)) {
        if message.label_ids.contains(l) {
            add.push(l.clone());
        } else {
            remove.push(l.clone());
        }
    }
    let delta = !add.is_empty() || !remove.is_empty();
    let flags = touched
        .iter()
        .any(|l| l == UNREAD || l == STARRED || l == DRAFT);
    match (delta, flags) {
        (true, true) if *spare == 0 => vec![SyncChange::MessageUpsert {
            message: Box::new(to_provider(message, &labels.listed)),
        }],
        (true, true) => {
            *spare -= 1;
            vec![
                SyncChange::MessageMailboxes {
                    key: key.to_owned(),
                    add,
                    remove,
                },
                SyncChange::MessageFlags {
                    key: key.to_owned(),
                    flags: flags_of(&message.label_ids),
                },
            ]
        }
        (true, false) => vec![SyncChange::MessageMailboxes {
            key: key.to_owned(),
            add,
            remove,
        }],
        (false, true) => vec![SyncChange::MessageFlags {
            key: key.to_owned(),
            flags: flags_of(&message.label_ids),
        }],
        (false, false) => Vec::new(),
    }
}

async fn incremental_step(
    inner: &Inner,
    cursor: &mut Cursor,
    labels: &mut LabelSnapshot,
    budget: usize,
    changes: &mut Vec<SyncChange>,
    cancel: &CancellationToken,
) -> Result<bool, ProviderError> {
    for _ in 0..MAX_EMPTY_PAGES {
        let remaining = budget - changes.len();
        let page = inner
            .api
            .history(cursor.h, None, HISTORY_PAGE, cancel)
            .await?;
        let items = flatten(&page.history);
        let start = usize::try_from(cursor.skip)
            .unwrap_or(usize::MAX)
            .min(items.len());

        // Group items per message (first appearance order) within the budget.
        let mut order: Vec<String> = Vec::new();
        let mut groups: BTreeMap<String, Group> = BTreeMap::new();
        let mut consumed = 0usize;
        for item in &items[start..] {
            let id = item.id().to_owned();
            if !groups.contains_key(&id) {
                if order.len() >= remaining {
                    break;
                }
                order.push(id.clone());
            }
            let g = groups.entry(id).or_default();
            match item {
                Item::Added(_) => g.added = true,
                Item::Deleted(_) => g.deleted = true,
                Item::Labels(_, ls) => g.touched.extend(ls.iter().cloned()),
            }
            consumed += 1;
        }

        let to_fetch: Vec<String> = order
            .iter()
            .filter(|id| groups.get(*id).is_some_and(|g| !g.deleted) && is_gmail_id(id))
            .cloned()
            .collect();
        let fetched = inner
            .api
            .get_many(&to_fetch, Format::Metadata, cancel)
            .await?;
        let current: BTreeMap<&str, &GmailMessage> = to_fetch
            .iter()
            .zip(&fetched)
            .filter_map(|(id, m)| m.as_ref().map(|m| (id.as_str(), m)))
            .collect();
        if relist_if_needed(
            inner,
            cursor,
            labels,
            current.values().copied(),
            budget,
            changes,
            cancel,
        )
        .await?
        {
            return Ok(true);
        }

        let mut spare = remaining - order.len();
        for id in &order {
            let Some(g) = groups.get(id) else { continue };
            match current.get(id.as_str()) {
                _ if g.deleted => changes.push(SyncChange::MessageRemove { key: id.clone() }),
                None => changes.push(SyncChange::MessageRemove { key: id.clone() }),
                Some(m) if g.added => changes.push(SyncChange::MessageUpsert {
                    message: Box::new(to_provider(m, &labels.listed)),
                }),
                Some(m) => changes.extend(label_changes(id, m, &g.touched, labels, &mut spare)),
            }
        }

        let total_consumed = start + consumed;
        if total_consumed < items.len() {
            cursor.skip = u32::try_from(total_consumed).unwrap_or(u32::MAX);
            return Ok(true);
        }
        cursor.skip = 0;
        if page.next_page_token.is_some() {
            let last = page.history.last().map(|r| r.id.as_str());
            cursor.h = parse_history_id(last)?.max(cursor.h);
            if !changes.is_empty() || changes.len() >= budget {
                return Ok(true);
            }
            continue;
        }
        cursor.h = parse_history_id(page.history_id.as_deref())
            .unwrap_or(cursor.h)
            .max(cursor.h);
        return Ok(false);
    }
    Ok(true)
}
