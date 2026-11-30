//! Pull-based, folder-by-folder sync.
//!
//! Each call resumes from the cursor and returns at most `batch_size`
//! changes together with a cursor that describes exactly what was emitted,
//! so a crash resumes mid-folder without skipping or repeating work.
//!
//! - A pass first reports mailbox structure (removals, upserts, resets of
//!   folders that became unselectable), then walks selectable folders: inbox
//!   first, junk and trash last.
//! - Per folder: EXAMINE; UIDVALIDITY change => `mailbox_reset` and a fresh
//!   start. A new folder state records its baseline (UIDNEXT,
//!   HIGHESTMODSEQ) **before** existing mail is listed, so mail arriving
//!   during the initial sync is found by the "new" stage.
//! - Stages: initial window (newest first, `since`, metadata only, in
//!   bounded windows), new UIDs at or above the baseline, flag changes
//!   (CONDSTORE `CHANGEDSINCE`, otherwise a bounded re-poll), removals by
//!   UID-set comparison.
//! - Every fetch is metadata or `BODY.PEEK` on a mailbox opened with `EXAMINE`.

use std::collections::{BTreeMap, HashMap};

use offtray_contracts::Instant;
use offtray_contracts::domain::SyncProgress;
use offtray_contracts::provider::{
    CancellationToken, ProviderError, SyncBatch, SyncChange, SyncRequest,
};

use crate::adapter::{ImapSmtpAdapter, imap_op};
use crate::cursor::{FolderState, Pass, Stage, SyncCursor, decode_flags, encode_flags, flag_bits};
use crate::imap::{ImapSession, MailboxStatus, is_uid_validity_changed};
use crate::keys::message_key;
use crate::mailboxes::{MailboxInfo, sync_priority};
use crate::message::flags_of;
use crate::uidset::{UidSet, sequence_set};

const MAX_BATCH: usize = 1_000;
const FETCH_CHUNK: usize = 100;
const SEARCH_WINDOW: u32 = 2_000;

struct Out {
    changes: Vec<SyncChange>,
    cap: usize,
}

impl Out {
    fn push(&mut self, change: SyncChange) {
        self.changes.push(change);
    }
    fn full(&self) -> bool {
        self.changes.len() >= self.cap
    }
    fn remaining(&self) -> usize {
        self.cap.saturating_sub(self.changes.len())
    }
}

fn batch(cursor: &SyncCursor, out: Out, more: bool) -> SyncBatch {
    SyncBatch {
        changes: out.changes,
        cursor: cursor.serialize(),
        progress: Some(SyncProgress {
            done: cursor.done,
            total: None,
        }),
        more,
    }
}

/// `d-Mon-yyyy` (UTC) for SEARCH SINCE.
pub fn imap_date(ms: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let days = ms.div_euclid(86_400_000);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let month = MONTHS[usize::try_from(m - 1).unwrap_or(0)];
    format!("{d}-{month}-{y}")
}

/// Bounded flag re-poll without CONDSTORE: the newest half of the budget
/// every pass, plus a rotating window over the older messages.
pub fn poll_selection(known: &UidSet, offset: u32, limit: usize) -> (Vec<u32>, u32) {
    let all: Vec<u32> = known.iter().rev().collect();
    let newest = all.len().min(limit.div_ceil(2));
    let mut uids: Vec<u32> = all.iter().take(newest).copied().collect();
    let older = &all[newest..];
    if older.is_empty() {
        uids.sort_unstable();
        return (uids, 0);
    }
    let window = older.len().min(limit - newest);
    let start = usize::try_from(offset).unwrap_or(0) % older.len();
    for i in 0..window {
        if let Some(u) = older.get((start + i) % older.len()) {
            uids.push(*u);
        }
    }
    uids.sort_unstable();
    let next = (start + window) % older.len();
    (uids, u32::try_from(next).unwrap_or(0))
}

fn fresh_state(status: &MailboxStatus, condstore: bool) -> FolderState {
    let n = status.uid_next.max(1);
    FolderState {
        v: status.uid_validity,
        n,
        m: if condstore {
            status.highest_modseq
        } else {
            None
        },
        k: String::new(),
        i: (status.exists > 0).then_some(n),
        p: 0,
        f: None,
    }
}

pub(crate) async fn run(
    adapter: &ImapSmtpAdapter,
    request: SyncRequest,
    cancel: &CancellationToken,
) -> Result<SyncBatch, ProviderError> {
    let mut cursor = match &request.cursor {
        Some(text) => SyncCursor::parse(text)?,
        None => SyncCursor::new(request.since.map(Instant::as_millis)),
    };
    let mut out = Out {
        changes: Vec::new(),
        cap: request.batch_size.clamp(1, MAX_BATCH),
    };
    let mut guard = adapter.primary.lock().await;
    let mailboxes = imap_op!(adapter, guard, cancel, retry = true, |s| adapter
        .refresh_mailboxes(s)
        .await)?;

    if cursor.pass.is_none() {
        structure(&mut cursor, &mailboxes, &mut out);
        if out.full() {
            return Ok(batch(&cursor, out, true));
        }
        let mut selectable: Vec<&MailboxInfo> = mailboxes.iter().filter(|m| m.selectable).collect();
        selectable.sort_by(|a, b| {
            sync_priority(a.role)
                .cmp(&sync_priority(b.role))
                .then_with(|| a.path.cmp(&b.path))
        });
        cursor.pass = Some(Pass::new(
            selectable.iter().map(|m| m.key.clone()).collect(),
        ));
    }

    loop {
        let Some(head) = cursor.pass.as_ref().and_then(|p| p.queue.first().cloned()) else {
            cursor.pass = None;
            break;
        };
        let Some(mailbox) = mailboxes.iter().find(|m| m.key == head && m.selectable) else {
            // Gone or no longer selectable: reported by the next pass's structure step.
            if let Some(p) = cursor.pass.as_mut() {
                p.advance();
            }
            continue;
        };
        let complete =
            sync_folder(adapter, &mut guard, cancel, &mut cursor, mailbox, &mut out).await?;
        if complete && let Some(p) = cursor.pass.as_mut() {
            p.advance();
        }
        if out.full() {
            return Ok(batch(&cursor, out, true));
        }
    }
    Ok(batch(&cursor, out, false))
}

/// Mailbox structure: removals, upserts for new/changed folders, resets of
/// folders that are no longer selectable.
fn structure(cursor: &mut SyncCursor, mailboxes: &[MailboxInfo], out: &mut Out) {
    let current: HashMap<&str, &MailboxInfo> =
        mailboxes.iter().map(|m| (m.key.as_str(), m)).collect();
    let gone: Vec<String> = cursor
        .mailboxes
        .keys()
        .filter(|k| !current.contains_key(k.as_str()))
        .cloned()
        .collect();
    for key in gone {
        if out.full() {
            return;
        }
        cursor.mailboxes.remove(&key);
        cursor.folders.remove(&key);
        out.push(SyncChange::MailboxRemove { mailbox_key: key });
    }
    for m in mailboxes {
        let signature = m.signature();
        if cursor.mailboxes.get(&m.key) != Some(&signature) {
            if out.full() {
                return;
            }
            cursor.mailboxes.insert(m.key.clone(), signature);
            out.push(SyncChange::MailboxUpsert {
                mailbox: m.provider.clone(),
            });
        }
    }
    for m in mailboxes {
        if !m.selectable && cursor.folders.contains_key(&m.key) {
            if out.full() {
                return;
            }
            cursor.folders.remove(&m.key);
            out.push(SyncChange::MailboxReset {
                mailbox_key: m.key.clone(),
            });
        }
    }
}

/// Runs the head folder's stages. `Ok(true)` when the folder is complete,
/// `Ok(false)` when the batch filled first.
async fn sync_folder(
    adapter: &ImapSmtpAdapter,
    guard: &mut Option<ImapSession>,
    cancel: &CancellationToken,
    cursor: &mut SyncCursor,
    mailbox: &MailboxInfo,
    out: &mut Out,
) -> Result<bool, ProviderError> {
    let mut resets = 0u8;
    loop {
        match folder_stages(adapter, guard, cancel, cursor, mailbox, out).await {
            Err(e) if is_uid_validity_changed(&e) => {
                resets += 1;
                if resets > 1 {
                    return Err(ProviderError::transient("The folder changed during sync.")
                        .with_diagnostic("uidvalidity:unstable"));
                }
                // Detected between steps: reset and start the folder over.
                cursor.folders.remove(&mailbox.key);
                out.push(SyncChange::MailboxReset {
                    mailbox_key: mailbox.key.clone(),
                });
                if let Some(p) = cursor.pass.as_mut() {
                    let queue = std::mem::take(&mut p.queue);
                    *p = Pass::new(queue);
                }
            }
            Err(e) if e.category == offtray_contracts::ErrorCategory::NotFound => {
                // The folder vanished between LIST and EXAMINE.
                return Ok(true);
            }
            other => return other,
        }
    }
}

#[allow(clippy::too_many_lines)]
async fn folder_stages(
    adapter: &ImapSmtpAdapter,
    guard: &mut Option<ImapSession>,
    cancel: &CancellationToken,
    cursor: &mut SyncCursor,
    mailbox: &MailboxInfo,
    out: &mut Out,
) -> Result<bool, ProviderError> {
    let path = mailbox.path.as_str();
    let key = mailbox.key.as_str();
    let status = imap_op!(adapter, guard, cancel, retry = true, |s| s
        .examine(path)
        .await)?;
    let condstore_server = adapter.server_caps().condstore;
    let SyncCursor {
        folders,
        pass,
        done,
        since,
        ..
    } = cursor;
    let Some(pass) = pass.as_mut() else {
        return Ok(true);
    };
    let uv = status.uid_validity;
    match folders.get(key) {
        Some(state) if state.v != uv => {
            out.push(SyncChange::MailboxReset {
                mailbox_key: key.to_owned(),
            });
            tracing::info!(operation = "sync", event = "uidvalidity_reset");
            folders.insert(key.to_owned(), fresh_state(&status, condstore_server));
            let queue = std::mem::take(&mut pass.queue);
            *pass = Pass::new(queue);
            pass.fresh = true;
        }
        Some(_) => {}
        None => {
            folders.insert(key.to_owned(), fresh_state(&status, condstore_server));
            let queue = std::mem::take(&mut pass.queue);
            *pass = Pass::new(queue);
            pass.fresh = true;
        }
    }
    let Some(state) = folders.get_mut(key) else {
        return Ok(true);
    };
    let mut known = UidSet::parse(&state.k).unwrap_or_default();
    // Without CONDSTORE the last reported flags are remembered, so the
    // bounded re-poll reports only real changes.
    let track_flags = !condstore_server;
    let mut memo = if track_flags {
        decode_flags(&known, state.f.as_deref().unwrap_or(""))
    } else {
        BTreeMap::new()
    };
    // Messages upserted by this call: their flags are already current.
    let mut upserted_now = std::collections::HashSet::new();
    let since_ms = *since;
    let since_clause = since.map_or_else(String::new, |ms| format!(" SINCE {}", imap_date(ms)));

    macro_rules! save {
        () => {{
            state.k = known.to_string();
            state.f = track_flags.then(|| encode_flags(&known, &memo));
        }};
    }
    macro_rules! save_and_stop {
        () => {{
            save!();
            return Ok(false);
        }};
    }

    loop {
        if out.full() {
            save_and_stop!();
        }
        match pass.stage {
            Stage::Initial => {
                let Some(mut below) = state.i else {
                    pass.stage = Stage::New;
                    continue;
                };
                let mut width = SEARCH_WINDOW;
                while below > 1 {
                    let lo = below.saturating_sub(width).max(1);
                    let hi = below - 1;
                    let query = format!("UID {lo}:{hi}{since_clause}");
                    let found = imap_op!(adapter, guard, cancel, retry = true, |s| {
                        s.ensure_examined(path, uv).await?;
                        s.uid_search(&query).await
                    })?;
                    let mut pending: Vec<u32> = found
                        .into_iter()
                        .filter(|u| *u >= lo && *u <= hi && !known.contains(*u))
                        .collect();
                    pending.sort_unstable_by(|a, b| b.cmp(a));
                    if pending.is_empty() {
                        below = lo;
                        state.i = Some(lo);
                        width = width.saturating_mul(2);
                        continue;
                    }
                    width = SEARCH_WINDOW;
                    for whole in pending.chunks(FETCH_CHUNK) {
                        let take = whole.len().min(out.remaining());
                        if take == 0 {
                            save_and_stop!();
                        }
                        let chunk = &whole[..take];
                        let set = sequence_set(chunk.iter().copied());
                        let fetched = imap_op!(adapter, guard, cancel, retry = true, |s| {
                            s.ensure_examined(path, uv).await?;
                            s.fetch_metadata(&set, path, key, uv).await
                        })?;
                        let mut by_uid: HashMap<u32, _> = fetched.into_iter().collect();
                        for uid in chunk {
                            // SEARCH SINCE has day granularity: apply the exact bound.
                            if !known.contains(*uid)
                                && let Some(message) = by_uid.remove(uid)
                                && since_ms.is_none_or(|s| message.received_at.as_millis() >= s)
                            {
                                if track_flags {
                                    memo.insert(*uid, flag_bits(message.flags));
                                }
                                out.push(SyncChange::MessageUpsert {
                                    message: Box::new(message),
                                });
                                known.insert(*uid);
                                upserted_now.insert(*uid);
                                *done += 1;
                            }
                            state.i = Some(*uid);
                        }
                        if take < whole.len() {
                            save_and_stop!();
                        }
                    }
                    // The whole window [lo, below) was considered.
                    below = lo;
                    state.i = Some(lo);
                }
                state.i = None;
                pass.stage = Stage::New;
            }
            Stage::New => {
                if status.uid_next > state.n {
                    let baseline = state.n;
                    let query = format!("UID {baseline}:*");
                    let found = imap_op!(adapter, guard, cancel, retry = true, |s| {
                        s.ensure_examined(path, uv).await?;
                        s.uid_search(&query).await
                    })?;
                    let fresh: Vec<u32> = found
                        .into_iter()
                        .filter(|u| *u >= baseline && !known.contains(*u))
                        .collect();
                    for whole in fresh.chunks(FETCH_CHUNK) {
                        let take = whole.len().min(out.remaining());
                        if take == 0 {
                            save_and_stop!();
                        }
                        let chunk = &whole[..take];
                        let set = sequence_set(chunk.iter().copied());
                        let fetched = imap_op!(adapter, guard, cancel, retry = true, |s| {
                            s.ensure_examined(path, uv).await?;
                            s.fetch_metadata(&set, path, key, uv).await
                        })?;
                        let mut messages: Vec<_> = fetched
                            .into_iter()
                            .filter(|(u, _)| chunk.contains(u) && !known.contains(*u))
                            .collect();
                        messages.sort_by_key(|(u, _)| *u);
                        messages.dedup_by_key(|(u, _)| *u);
                        for (uid, message) in messages {
                            if track_flags {
                                memo.insert(uid, flag_bits(message.flags));
                            }
                            out.push(SyncChange::MessageUpsert {
                                message: Box::new(message),
                            });
                            known.insert(uid);
                            upserted_now.insert(uid);
                        }
                        if take < whole.len() {
                            save_and_stop!();
                        }
                    }
                    let max_new = fresh.last().map_or(0, |u| u.saturating_add(1));
                    state.n = state.n.max(status.uid_next).max(max_new);
                }
                pass.stage = Stage::Flags;
            }
            Stage::Flags => {
                if pass.fresh {
                    pass.stage = Stage::Removals;
                    continue;
                }
                let condstore = condstore_server && status.highest_modseq.is_some();
                if condstore && pass.modseq_target.is_none() {
                    pass.modseq_target = status.highest_modseq;
                }
                let changed: Vec<(u32, Vec<String>)> = match (condstore, state.m) {
                    (true, Some(m)) => {
                        if pass.modseq_target.is_some_and(|t| t > m) {
                            imap_op!(adapter, guard, cancel, retry = true, |s| {
                                s.ensure_examined(path, uv).await?;
                                s.fetch_flags("1:*", Some(m)).await
                            })?
                        } else {
                            Vec::new()
                        }
                    }
                    _ if known.is_empty() => Vec::new(),
                    _ => {
                        let (uids, next) =
                            poll_selection(&known, state.p, adapter.runtime.flag_poll_limit.max(1));
                        pass.poll_next = Some(next);
                        let set = sequence_set(uids.into_iter().filter(|u| *u > pass.flags_after));
                        imap_op!(adapter, guard, cancel, retry = true, |s| {
                            s.ensure_examined(path, uv).await?;
                            s.fetch_flags(&set, None).await
                        })?
                    }
                };
                let mut latest: Vec<(u32, Vec<String>)> = changed
                    .into_iter()
                    .filter(|(u, _)| {
                        *u > pass.flags_after && known.contains(*u) && !upserted_now.contains(u)
                    })
                    .collect();
                latest.sort_by_key(|(u, _)| *u);
                latest.dedup_by_key(|(u, _)| *u);
                for (uid, names) in latest {
                    let flags = flags_of(&names);
                    if track_flags {
                        let bits = flag_bits(flags);
                        if memo.get(&uid) == Some(&bits) {
                            continue;
                        }
                        if out.full() {
                            save_and_stop!();
                        }
                        memo.insert(uid, bits);
                    } else if out.full() {
                        save_and_stop!();
                    }
                    out.push(SyncChange::MessageFlags {
                        key: message_key(path, uv, uid),
                        flags,
                    });
                    pass.flags_after = uid;
                }
                pass.stage = Stage::Removals;
            }
            Stage::Removals => {
                if !known.is_empty() {
                    let present = imap_op!(adapter, guard, cancel, retry = true, |s| {
                        s.ensure_examined(path, uv).await?;
                        s.uid_search("ALL").await
                    })?;
                    let removed: Vec<u32> = known
                        .iter()
                        .filter(|u| present.binary_search(u).is_err())
                        .collect();
                    for uid in removed {
                        if out.full() {
                            save_and_stop!();
                        }
                        out.push(SyncChange::MessageRemove {
                            key: message_key(path, uv, uid),
                        });
                        known.remove(uid);
                        memo.remove(&uid);
                    }
                }
                if let Some(target) = pass.modseq_target {
                    state.m = Some(target);
                }
                if let Some(next) = pass.poll_next {
                    state.p = next;
                }
                save!();
                return Ok(true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_imap_dates() {
        assert_eq!(imap_date(0), "1-Jan-1970");
        assert_eq!(imap_date(1_780_272_000_000), "1-Jun-2026");
        assert_eq!(imap_date(1_780_272_000_000 + 30 * 86_400_000), "1-Jul-2026");
    }

    #[test]
    fn bounds_the_flag_repoll_and_rotates() {
        let known = UidSet::from_iter_unsorted(1..=20);
        let (first, next) = poll_selection(&known, 0, 6);
        assert_eq!(first.len(), 6);
        assert!(first.contains(&20) && first.contains(&19) && first.contains(&18));
        let (second, _) = poll_selection(&known, next, 6);
        let older = |v: &[u32]| v.iter().copied().filter(|u| *u < 18).collect::<Vec<_>>();
        assert_ne!(older(&first), older(&second));
    }
}
