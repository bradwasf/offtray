//! Provider draft synchronization (ADR 0019).
//!
//! One drafts worker per account. It
//!
//! 1. drains the durable provider delete queue (replaced copies, discarded
//!    and sent drafts), each key once, with backoff;
//! 2. pushes local drafts whose save is due (debounced after edits) with
//!    `save_draft(raw, replace_key)`. Every stored copy carries its own
//!    Message-ID `<token.seq@domain>`; the sequence number is committed before
//!    the provider call, so a crash or an ambiguous failure leaves at worst a
//!    copy with an older sequence number, which step 3 deletes;
//! 3. after each caught-up sync, reconciles the provider drafts (messages in
//!    Drafts) with the local drafts: links our copies, deletes superseded
//!    ones, imports drafts made elsewhere, removes drafts deleted elsewhere,
//!    and keeps both versions when a provider-side edit meets unsaved local
//!    edits.
//!
//! The local store is the source of truth: nothing here ever discards a
//! local edit that the provider does not hold. Logs carry categories and
//! counts only.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;
use offtray_contracts::domain::{DraftContent, DraftKind, EmailAddress};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::{AccountId, DraftId, Instant, MessageId};
use offtray_contracts::provider::{ProviderAdapter, ProviderError, SaveDraftRequest};
use offtray_mail::compose::{
    BuildLimits, BuildMimeInput, BuildPurpose, MessageIdChoice, OutgoingAttachment,
    OutgoingIdentity, RecipientLimits, build_mime_message, validate_recipients,
};
use offtray_mail::mime::{MimeLimits, parse_message};
use offtray_mail::retry::{RetryDecision, next_retry_delay_with};
use offtray_mail::sanitize::sanitize_compose_html;
use offtray_storage::StorageError;
use offtray_storage::repos::drafts::{
    DeleteMarks, DraftSyncInfo, NewDraft, ProviderDelete, ProviderDraftMessage,
};

use crate::events::Affected;
use crate::runtime::AccountRuntime;
use crate::shared::{Shared, random_unit, with_timeout};
use crate::time::after;

/// Quiet time after the last edit before a draft is saved at the provider.
pub(crate) const PUSH_DEBOUNCE: Duration = Duration::from_secs(5);
/// A draft edited continuously is still saved this long after the first
/// unsaved edit.
pub(crate) const PUSH_MAX_DELAY: Duration = Duration::from_secs(30);
/// Finished provider deletes are remembered this long (their copies may
/// still be in the local mirror until sync sees them go).
const DELETE_MEMORY: Duration = Duration::from_hours(30 * 24);
/// Work per worker round (the rest follows in the next round).
const PUSHES_PER_ROUND: u32 = 20;
const DELETES_PER_ROUND: u32 = 50;
const IMPORTS_PER_ROUND: usize = 25;
/// Provider drafts considered per reconciliation.
const MAX_PROVIDER_DRAFTS: u32 = 2_000;

/* ================================================================= worker */

pub(crate) async fn drafts_worker(shared: Arc<Shared>, rt: Arc<AccountRuntime>) {
    loop {
        if rt.cancel.is_cancelled() {
            break;
        }
        if !rt.is_paused() {
            match run_round(&shared, &rt).await {
                Ok(true) => continue, // more work is due right away
                Ok(false) => {}
                Err(StorageError::Closed) => break,
                Err(e) => tracing::warn!(
                    event = "drafts_round_failed",
                    account = %rt.alias,
                    code = e.code()
                ),
            }
        }
        let a = rt.id.clone();
        let next = shared
            .store
            .read(move |rx| {
                let push = rx.drafts().next_push_at(&a)?;
                let delete = rx.drafts().next_provider_delete_at(&a)?;
                Ok::<_, StorageError>(match (push, delete) {
                    (Some(p), Some(d)) => Some(p.min(d)),
                    (p, d) => p.or(d),
                })
            })
            .await
            .ok()
            .flatten()
            .filter(|_| !rt.is_paused());
        let timer = async {
            match next {
                Some(at) => shared.sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = rt.cancel.cancelled() => break,
            () = rt.wake_drafts.notified() => {}
            () = timer => {}
        }
    }
    tracing::debug!(event = "drafts_worker_stopped", account = %rt.alias);
}

/// One round: deletes, pushes, then reconciliation when sync asked for it.
/// Returns true when due work remains.
async fn run_round(shared: &Arc<Shared>, rt: &Arc<AccountRuntime>) -> Result<bool, StorageError> {
    let now = shared.now();
    let a = rt.id.clone();
    let (record, deletes, pushes) = shared
        .store
        .transaction(move |tx| {
            if let Some(cutoff) = now.checked_sub(DELETE_MEMORY) {
                tx.drafts().prune_provider_deletes(cutoff)?;
            }
            let record = tx.accounts().get(&a)?;
            let deletes = tx
                .drafts()
                .due_provider_deletes(&a, now, DELETES_PER_ROUND)?;
            let pushes = tx.drafts().due_pushes(&a, now, PUSHES_PER_ROUND)?;
            Ok::<_, StorageError>((record, deletes, pushes))
        })
        .await?;
    let Some(record) = record else {
        return Ok(false);
    };
    let reconcile = rt.drafts_reconcile.swap(false, Ordering::SeqCst);
    if deletes.is_empty() && pushes.is_empty() && !reconcile {
        return Ok(false);
    }
    let server_drafts = record.capabilities.server_drafts;
    let mut changed = false;
    if !server_drafts {
        // Nothing is stored at the provider for this account: drafts stay
        // local (an account can lose the capability, e.g. without UIDPLUS).
        for id in &pushes {
            let d = id.clone();
            shared
                .store
                .transaction(move |tx| tx.drafts().stop_push(&d))
                .await?;
            changed = true;
        }
    }
    if deletes.is_empty() && (pushes.is_empty() || !server_drafts) && !(reconcile && server_drafts)
    {
        if changed {
            publish(shared, &rt.id);
        }
        return Ok(false);
    }
    let adapter = match rt.adapter(shared, &rt.cancel).await {
        Ok(a) => a,
        Err(e) if e.is_cancelled() => return Ok(false),
        Err(e) => {
            // Offline or signed out: back off every due item.
            for d in &deletes {
                retry_delete(shared, d, &e).await?;
            }
            if server_drafts {
                for id in &pushes {
                    let attempts = attempts_of(shared, id).await?;
                    fail_push(shared, id, attempts, &e).await?;
                }
                if reconcile {
                    rt.drafts_reconcile.store(true, Ordering::SeqCst);
                }
            }
            rt.mark_disconnected().await;
            publish(shared, &rt.id);
            return Ok(false);
        }
    };
    let guard = rt.provider_lock.lock().await;
    for d in &deletes {
        if rt.cancel.is_cancelled() {
            return Ok(false);
        }
        changed |= run_delete(shared, rt, &adapter, d).await?;
    }
    if server_drafts {
        for id in &pushes {
            if rt.cancel.is_cancelled() {
                return Ok(false);
            }
            changed |= push(shared, rt, &adapter, id).await?;
        }
        if reconcile && !rt.cancel.is_cancelled() {
            changed |= reconcile_account(shared, rt, &adapter).await?;
        }
    }
    drop(guard);
    if changed {
        publish(shared, &rt.id);
    }
    let full = deletes.len() >= DELETES_PER_ROUND as usize
        || pushes.len() >= PUSHES_PER_ROUND as usize
        || rt.drafts_reconcile.load(Ordering::SeqCst);
    Ok(full)
}

fn publish(shared: &Shared, account: &AccountId) {
    shared
        .events
        .changed(ChangeScope::Drafts, Some(account), &Affected::all());
    shared
        .events
        .changed(ChangeScope::Conversations, Some(account), &Affected::all());
    shared.invalidate_counts();
}

/// Wakes the account's drafts worker (after an edit, a discard or a send).
pub(crate) fn wake(shared: &Shared, account: &AccountId) {
    if let Some(rt) = shared.runtime(account) {
        rt.wake_drafts.notify_one();
    }
}

/// Asks the account's drafts worker to reconcile (sync caught up).
pub(crate) fn request_reconcile(rt: &AccountRuntime) {
    rt.drafts_reconcile.store(true, Ordering::SeqCst);
    rt.wake_drafts.notify_one();
}

fn retry_at(shared: &Shared, attempts: u32, e: &ProviderError) -> Option<Instant> {
    let mut rng = random_unit;
    match next_retry_delay_with(
        attempts,
        e.category,
        e.retry_after,
        &mut rng,
        &shared.options.retry_policy,
    ) {
        RetryDecision::Retry { delay } => Some(after(shared.now(), delay)),
        RetryDecision::Reconcile { .. } | RetryDecision::Stop { .. } => None,
    }
}

/* ================================================================ deletes */

async fn run_delete(
    shared: &Shared,
    rt: &AccountRuntime,
    adapter: &Arc<dyn ProviderAdapter>,
    d: &ProviderDelete,
) -> Result<bool, StorageError> {
    let key = d.provider_key.clone();
    let result = with_timeout(shared, &rt.cancel, |t| {
        let adapter = Arc::clone(adapter);
        async move { adapter.delete_draft(&key, &t).await }
    })
    .await;
    match result {
        Ok(()) => {
            let id = d.id;
            shared
                .store
                .transaction(move |tx| tx.drafts().finish_provider_delete(id, true))
                .await?;
            tracing::debug!(event = "provider_draft_deleted", account = %rt.alias);
            Ok(true)
        }
        Err(e) if e.is_cancelled() => Ok(false),
        Err(e) => {
            tracing::info!(
                event = "provider_draft_delete_failed",
                account = %rt.alias,
                category = e.category.as_str()
            );
            retry_delete(shared, d, &e).await?;
            Ok(false)
        }
    }
}

async fn retry_delete(
    shared: &Shared,
    d: &ProviderDelete,
    e: &ProviderError,
) -> Result<(), StorageError> {
    let id = d.id;
    let at = match e.category {
        // Never retried: the provider refuses (not a draft, no capability).
        ErrorCategory::Unsupported | ErrorCategory::Conflict | ErrorCategory::Permanent => None,
        _ => retry_at(shared, d.attempts, e),
    };
    shared
        .store
        .transaction(move |tx| match at {
            Some(at) => tx.drafts().retry_provider_delete(id, at),
            None => tx.drafts().finish_provider_delete(id, false),
        })
        .await
}

/* ================================================================== push */

async fn attempts_of(shared: &Shared, id: &DraftId) -> Result<u32, StorageError> {
    let d = id.clone();
    Ok(shared
        .store
        .read(move |rx| rx.drafts().sync_info(&d))
        .await?
        .map_or(0, |i| i.push_attempts))
}

async fn fail_push(
    shared: &Shared,
    id: &DraftId,
    attempts: u32,
    e: &ProviderError,
) -> Result<(), StorageError> {
    let d = id.clone();
    if e.category == ErrorCategory::Unsupported {
        return shared
            .store
            .transaction(move |tx| tx.drafts().stop_push(&d))
            .await;
    }
    // A draft save is safe to repeat (a leftover copy is deleted by
    // reconciliation), so an ambiguous outcome is retried like a transient one.
    let at = if e.category == ErrorCategory::Ambiguous {
        let mut t = e.clone();
        t.category = ErrorCategory::Transient;
        retry_at(shared, attempts, &t)
    } else {
        retry_at(shared, attempts, e)
    };
    shared
        .store
        .transaction(move |tx| tx.drafts().fail_push(&d, at))
        .await
}

/// What a push needs, read in one snapshot.
struct PushInput {
    info: DraftSyncInfo,
    content: DraftContent,
    threading: offtray_storage::repos::drafts::DraftThreading,
    attachments: Vec<(
        offtray_contracts::domain::DraftAttachment,
        offtray_storage::BlobId,
    )>,
    identity: Option<offtray_contracts::domain::Identity>,
}

fn is_empty_content(c: &DraftContent) -> bool {
    c.to.is_empty()
        && c.cc.is_empty()
        && c.bcc.is_empty()
        && c.subject.trim().is_empty()
        && c.body_text.trim().is_empty()
        && c.body_html.as_deref().is_none_or(|h| h.trim().is_empty())
}

/// Saves one draft at the provider. Returns whether anything changed.
#[allow(clippy::too_many_lines)] // read, build, record, call, record: one flow
async fn push(
    shared: &Arc<Shared>,
    rt: &AccountRuntime,
    adapter: &Arc<dyn ProviderAdapter>,
    id: &DraftId,
) -> Result<bool, StorageError> {
    let d = id.clone();
    let input = shared
        .store
        .read(move |rx| {
            let Some(draft) = rx.drafts().get(&d, None)? else {
                return Ok::<_, StorageError>(None);
            };
            let Some(info) = rx.drafts().sync_info(&d)? else {
                return Ok(None);
            };
            let threading = rx.drafts().threading(&d, None)?.unwrap_or(
                offtray_storage::repos::drafts::DraftThreading {
                    in_reply_to_rfc_id: None,
                    references: Vec::new(),
                    provider_draft_key: None,
                },
            );
            let attachments = rx.drafts().attachment_blobs(&d, None)?;
            let identity = rx
                .accounts()
                .identities(&draft.account_id)?
                .into_iter()
                .find(|i| i.id == draft.identity_id);
            Ok(Some(PushInput {
                info,
                content: draft.content(),
                threading,
                attachments,
                identity,
            }))
        })
        .await?;
    let Some(input) = input else {
        return Ok(false);
    };
    let info = &input.info;
    if info.send_job_id.is_some() {
        return Ok(false);
    }
    if info.provider_revision == 0
        && input.attachments.is_empty()
        && is_empty_content(&input.content)
    {
        // An empty draft that was never stored is not worth a provider copy.
        let d = id.clone();
        shared
            .store
            .transaction(move |tx| tx.drafts().stop_push(&d))
            .await?;
        return Ok(true);
    }
    let Some(identity) = input.identity.clone() else {
        let d = id.clone();
        shared
            .store
            .transaction(move |tx| tx.drafts().fail_push(&d, None))
            .await?;
        return Ok(true);
    };
    let token = match &info.provider_token {
        Some(t) => t.clone(),
        None => match crate::outbox::random_hex(16) {
            Ok(t) => t,
            Err(_) => return Ok(false),
        },
    };
    let seq = info.provider_seq.saturating_add(1);
    // Attachment bytes (bounded by the draft caps).
    let mut parts: Vec<(String, String, Vec<u8>)> = Vec::with_capacity(input.attachments.len());
    for (meta, blob) in &input.attachments {
        let bytes = shared
            .store
            .read_blob(blob, shared.options.max_attachment_bytes)
            .await?;
        parts.push((meta.filename.clone(), meta.mime_type.clone(), bytes));
    }
    let c = &input.content;
    // Incomplete addresses (typed half-way) are left out of the provider copy.
    let checked = validate_recipients(&c.to, &c.cc, &c.bcc, RecipientLimits::default());
    let built = {
        let outgoing: Vec<OutgoingAttachment<'_>> = parts
            .iter()
            .map(|(name, mime, bytes)| OutgoingAttachment {
                filename: name,
                mime_type: mime,
                content: bytes,
                content_id: None,
                inline: false,
            })
            .collect();
        let from = OutgoingIdentity {
            name: Some(identity.name.clone()).filter(|n| !n.trim().is_empty()),
            address: identity.address.clone(),
        };
        let text = Some(c.body_text.as_str()).filter(|t| !t.is_empty() || c.body_html.is_none());
        build_mime_message(&BuildMimeInput {
            identity: &from,
            to: &checked.to,
            cc: &checked.cc,
            bcc: &checked.bcc,
            subject: &c.subject,
            text,
            html: c.body_html.as_deref(),
            attachments: &outgoing,
            in_reply_to: input.threading.in_reply_to_rfc_id.as_deref(),
            references: &input.threading.references,
            message_id: MessageIdChoice::Generate {
                unique: format!("{token}.{seq}"),
            },
            date: shared.now(),
            purpose: BuildPurpose::Archive,
            limits: BuildLimits::default(),
        })
    };
    drop(parts);
    let built = match built {
        Ok(b) => b,
        Err(e) => {
            tracing::info!(
                event = "draft_push_unbuildable",
                account = %rt.alias,
                code = e.code()
            );
            let d = id.clone();
            shared
                .store
                .transaction(move |tx| tx.drafts().fail_push(&d, None))
                .await?;
            return Ok(true);
        }
    };
    // 1. Commit the sequence number and Message-ID before the provider call.
    let (d, rev, tok, mid) = (
        id.clone(),
        info.revision,
        token.clone(),
        built.message_id.clone(),
    );
    let begun = shared
        .store
        .transaction(move |tx| tx.drafts().begin_push(&d, rev, &tok, seq, &mid))
        .await?;
    if !begun {
        // Edited (or queued for sending) meanwhile: the next round has it.
        return Ok(false);
    }
    // 2. Store the new copy; the adapter removes the replaced one only
    //    after the new one is stored.
    let request = SaveDraftRequest {
        raw: Bytes::from(built.raw),
        replace_key: info.provider_draft_key.clone(),
    };
    let started = std::time::Instant::now();
    let result = with_timeout(shared, &rt.cancel, |t| {
        let adapter = Arc::clone(adapter);
        async move { adapter.save_draft(request, &t).await }
    })
    .await;
    tracing::info!(
        event = "draft_push",
        account = %rt.alias,
        ok = result.is_ok(),
        ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
    );
    match result {
        Ok(saved) => {
            // 3. Record the new key, 4. queue the replaced key (a no-op when
            //    the adapter already removed it).
            let d = id.clone();
            let old = info.provider_draft_key.clone();
            let account = info.account_id.clone();
            let old_mid = info.provider_message_id.clone();
            let tok = token.clone();
            shared
                .store
                .transaction(move |tx| {
                    tx.drafts().finish_push(&d, rev, &saved.key)?;
                    if let Some(old) = old.filter(|o| *o != saved.key) {
                        tx.drafts().enqueue_provider_delete(
                            &account,
                            &old,
                            old_mid.as_deref(),
                            Some(&tok),
                        )?;
                    }
                    Ok::<_, StorageError>(())
                })
                .await?;
            Ok(true)
        }
        Err(e) if e.is_cancelled() => {
            // Shutdown: the copy may or may not be stored; the next start
            // pushes again and reconciliation removes a leftover.
            let d = id.clone();
            let at = shared.now();
            shared
                .store
                .transaction(move |tx| tx.drafts().schedule_push(&d, at, at))
                .await?;
            Ok(false)
        }
        Err(e) => {
            tracing::info!(
                event = "draft_push_failed",
                account = %rt.alias,
                category = e.category.as_str()
            );
            if e.category != ErrorCategory::Unsupported {
                rt.mark_disconnected().await;
            }
            fail_push(shared, id, info.push_attempts, &e).await?;
            Ok(true)
        }
    }
}

/* ============================================================ reconcile */

/// `<token.seq@domain>` of a copy Offtray stored: the token.
pub(crate) fn token_of(message_id: &str) -> Option<&str> {
    let inner = message_id.strip_prefix('<')?;
    let (token, rest) = inner.split_once('.')?;
    let (seq, _) = rest.split_once('@')?;
    (token.len() == 32
        && token.bytes().all(|b| b.is_ascii_hexdigit())
        && !seq.is_empty()
        && seq.bytes().all(|b| b.is_ascii_digit()))
    .then_some(token)
}

/// What reconciliation decided for one local draft.
enum Plan {
    Link {
        draft: DraftId,
        linked: String,
        key: Option<String>,
        /// The stored revision is unknown (the save was never confirmed):
        /// save the current content again.
        resave: bool,
    },
    Adopt {
        draft: DraftId,
        copy: ProviderDraftMessage,
        key: Option<String>,
    },
    Conflict {
        draft: DraftId,
        copy: ProviderDraftMessage,
        key: String,
    },
    DeletedElsewhere {
        draft: DraftId,
    },
    Detach {
        draft: DraftId,
    },
    Import {
        copy: ProviderDraftMessage,
    },
    Delete {
        key: String,
        message_id: Option<String>,
        token: Option<String>,
    },
}

fn has_unsaved_edits(d: &DraftSyncInfo) -> bool {
    d.revision > d.provider_revision || d.push_after.is_some()
}

/// Compares provider drafts with local drafts; see the module docs.
#[allow(clippy::too_many_lines)] // one decision table per local draft, then imports
fn plan(
    drafts: &[DraftSyncInfo],
    messages: &[ProviderDraftMessage],
    marks: &DeleteMarks,
) -> Vec<Plan> {
    let mut out = Vec::new();
    let mut claimed: HashSet<usize> = HashSet::new();
    for d in drafts {
        let cands: Vec<usize> = messages
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                d.provider_linked_key.as_deref() == Some(m.key.as_str())
                    || d.provider_draft_key.as_deref() == Some(m.key.as_str())
                    || (m.rfc_message_id.is_some() && m.rfc_message_id == d.provider_message_id)
                    || match (&d.provider_token, m.rfc_message_id.as_deref()) {
                        (Some(t), Some(r)) => token_of(r) == Some(t.as_str()),
                        _ => false,
                    }
            })
            .map(|(i, _)| i)
            .collect();
        claimed.extend(cands.iter().copied());
        if d.send_job_id.is_some() {
            continue;
        }
        let is_latest = |m: &ProviderDraftMessage| {
            m.rfc_message_id.is_some() && m.rfc_message_id == d.provider_message_id
        };
        let superseded = |keep: Option<&str>, protect: Option<&str>, out: &mut Vec<Plan>| {
            // Older copies of ours (older sequence number): delete them.
            for &i in &cands {
                let m = &messages[i];
                let ours = match (&d.provider_token, m.rfc_message_id.as_deref()) {
                    (Some(t), Some(r)) => token_of(r) == Some(t.as_str()),
                    _ => false,
                };
                if ours
                    && !is_latest(m)
                    && keep != Some(m.key.as_str())
                    && protect != Some(m.key.as_str())
                    && !marks.keys.contains(&m.key)
                {
                    out.push(Plan::Delete {
                        key: m.key.clone(),
                        message_id: m.rfc_message_id.clone(),
                        token: d.provider_token.clone(),
                    });
                }
            }
        };
        match d.provider_linked_key.as_deref() {
            None => {
                // Waiting for the copy of our last save (or never stored).
                if d.provider_message_id.is_none() {
                    continue;
                }
                let latest: Vec<usize> = cands
                    .iter()
                    .copied()
                    .filter(|&i| is_latest(&messages[i]))
                    .collect();
                let Some(&keep) = latest
                    .iter()
                    .find(|&&i| d.provider_draft_key.as_deref() == Some(messages[i].key.as_str()))
                    .or_else(|| latest.last())
                else {
                    continue; // not seen yet: deleting older copies could race the save
                };
                let k = messages[keep].key.clone();
                // A key naming an older copy of ours is stale (a save was
                // stored but never recorded): the latest copy takes over.
                let stale_key = d.provider_draft_key.as_deref().is_some_and(|key| {
                    cands
                        .iter()
                        .any(|&i| messages[i].key == key && !is_latest(&messages[i]))
                });
                out.push(Plan::Link {
                    draft: d.id.clone(),
                    linked: k.clone(),
                    key: (d.provider_draft_key.is_none() || stale_key).then(|| k.clone()),
                    resave: has_unsaved_edits(d) && d.push_after.is_none(),
                });
                let protect = if stale_key {
                    None
                } else {
                    d.provider_draft_key.as_deref()
                };
                superseded(Some(&k), protect, &mut out);
            }
            Some(linked) => {
                let present = cands.iter().any(|&i| messages[i].key == linked);
                let newer: Vec<usize> = cands
                    .iter()
                    .copied()
                    .filter(|&i| is_latest(&messages[i]) && messages[i].key != linked)
                    .collect();
                if let Some(&i) = newer.last() {
                    // Our latest Message-ID under a new key that we did not
                    // store: another client re-saved the draft.
                    let copy = messages[i].clone();
                    let key_was_message = d.provider_draft_key.as_deref() == Some(linked)
                        || d.provider_draft_key.is_none();
                    if has_unsaved_edits(d) {
                        let key = if key_was_message {
                            copy.key.clone()
                        } else {
                            d.provider_draft_key
                                .clone()
                                .unwrap_or_else(|| copy.key.clone())
                        };
                        out.push(Plan::Conflict {
                            draft: d.id.clone(),
                            copy,
                            key,
                        });
                    } else {
                        let key = key_was_message.then(|| copy.key.clone());
                        out.push(Plan::Adopt {
                            draft: d.id.clone(),
                            copy,
                            key,
                        });
                    }
                    if present && !marks.keys.contains(linked) {
                        out.push(Plan::Delete {
                            key: linked.to_owned(),
                            message_id: None,
                            token: None,
                        });
                    }
                } else if !present && !cands.iter().any(|&i| is_latest(&messages[i])) {
                    if has_unsaved_edits(d) {
                        out.push(Plan::Detach {
                            draft: d.id.clone(),
                        });
                    } else {
                        out.push(Plan::DeletedElsewhere {
                            draft: d.id.clone(),
                        });
                    }
                } else {
                    superseded(Some(linked), d.provider_draft_key.as_deref(), &mut out);
                }
            }
        }
    }
    let mut imports = 0usize;
    for (i, m) in messages.iter().enumerate() {
        if claimed.contains(&i) || marks.keys.contains(&m.key) {
            continue;
        }
        let rfc = m.rfc_message_id.as_deref();
        if rfc.is_some_and(|r| marks.message_ids.contains(r)) {
            continue;
        }
        if let Some(t) = rfc.and_then(token_of)
            && marks.tokens.contains(t)
        {
            // A leftover copy of a draft that was discarded or sent.
            out.push(Plan::Delete {
                key: m.key.clone(),
                message_id: m.rfc_message_id.clone(),
                token: Some(t.to_owned()),
            });
            continue;
        }
        if imports < IMPORTS_PER_ROUND {
            imports += 1;
            out.push(Plan::Import { copy: m.clone() });
        }
    }
    out
}

#[allow(clippy::too_many_lines)] // one arm per decision
async fn reconcile_account(
    shared: &Arc<Shared>,
    rt: &AccountRuntime,
    adapter: &Arc<dyn ProviderAdapter>,
) -> Result<bool, StorageError> {
    let a = rt.id.clone();
    let (drafts, mut messages, marks) = shared
        .store
        .read(move |rx| {
            Ok::<_, StorageError>((
                rx.drafts().sync_infos(&a)?,
                rx.drafts()
                    .provider_draft_messages(&a, MAX_PROVIDER_DRAFTS)?,
                rx.drafts().provider_delete_marks(&a)?,
            ))
        })
        .await?;
    // Sync keeps a Message-ID that another stored message already uses out
    // of the index (a re-saved draft keeps its Message-ID), so drafts not
    // tied to a local draft by key and without one are read first: their
    // Message-ID decides whether they are a copy of a local draft.
    let mut parsed: HashMap<String, Imported> = HashMap::new();
    let mut unresolved = false;
    let held_keys: HashSet<&str> = drafts
        .iter()
        .flat_map(|d| {
            [
                d.provider_linked_key.as_deref(),
                d.provider_draft_key.as_deref(),
            ]
        })
        .flatten()
        .collect();
    let unknown: Vec<usize> = messages
        .iter()
        .enumerate()
        .filter(|(_, m)| {
            m.rfc_message_id.is_none()
                && !marks.keys.contains(&m.key)
                && !held_keys.contains(m.key.as_str())
        })
        .map(|(i, _)| i)
        .collect();
    for (n, i) in unknown.into_iter().enumerate() {
        if n >= IMPORTS_PER_ROUND {
            unresolved = true;
            rt.drafts_reconcile.store(true, Ordering::SeqCst);
            break;
        }
        let copy = messages[i].clone();
        match fetch_draft(shared, rt, adapter, &copy).await? {
            Some(imported) => {
                messages[i].rfc_message_id.clone_from(&imported.message_id);
                parsed.insert(copy.key, imported);
            }
            None => unresolved = true,
        }
    }
    let mut plans = plan(&drafts, &messages, &marks);
    if unresolved {
        // A copy we could not read may belong to a local draft: decide
        // "deleted elsewhere" only once every copy is known.
        plans.retain(|p| !matches!(p, Plan::DeletedElsewhere { .. } | Plan::Detach { .. }));
    }
    if plans.is_empty() {
        return Ok(false);
    }
    let mut counts = [0u32; 7];
    let mut more = false;
    for p in plans {
        if rt.cancel.is_cancelled() {
            break;
        }
        match p {
            Plan::Link {
                draft,
                linked,
                key,
                resave,
            } => {
                counts[0] += 1;
                let now = shared.now();
                shared
                    .store
                    .transaction(move |tx| {
                        tx.drafts().link_copy(&draft, &linked, key.as_deref())?;
                        if resave {
                            tx.drafts().schedule_push(&draft, now, now)?;
                        } else {
                            tx.drafts().confirm_synced(&draft)?;
                        }
                        Ok::<_, StorageError>(())
                    })
                    .await?;
                more |= resave;
            }
            Plan::Delete {
                key,
                message_id,
                token,
            } => {
                counts[1] += 1;
                let a = rt.id.clone();
                shared
                    .store
                    .transaction(move |tx| {
                        tx.drafts().enqueue_provider_delete(
                            &a,
                            &key,
                            message_id.as_deref(),
                            token.as_deref(),
                        )
                    })
                    .await?;
                more = true;
            }
            Plan::DeletedElsewhere { draft } => {
                counts[2] += 1;
                shared
                    .store
                    .transaction(move |tx| tx.drafts().delete(&draft, None).map(|_| ()))
                    .await?;
            }
            Plan::Detach { draft } => {
                counts[3] += 1;
                let Ok(token) = crate::outbox::random_hex(16) else {
                    continue;
                };
                let now = shared.now();
                shared
                    .store
                    .transaction(move |tx| tx.drafts().detach_provider(&draft, &token, false, now))
                    .await?;
            }
            Plan::Adopt { draft, copy, key } => {
                counts[4] += 1;
                let imported = match parsed.remove(&copy.key) {
                    Some(p) => Some(p),
                    None => fetch_draft(shared, rt, adapter, &copy).await?,
                };
                let Some(imported) = imported else {
                    continue;
                };
                adopt(shared, &draft, &copy, key, imported).await?;
            }
            Plan::Conflict { draft, copy, key } => {
                counts[5] += 1;
                let imported = match parsed.remove(&copy.key) {
                    Some(p) => Some(p),
                    None => fetch_draft(shared, rt, adapter, &copy).await?,
                };
                let Some(imported) = imported else {
                    continue;
                };
                let Ok(token) = crate::outbox::random_hex(16) else {
                    continue;
                };
                let now = shared.now();
                let d = draft.clone();
                // The local version is saved as a new provider draft...
                shared
                    .store
                    .transaction(move |tx| tx.drafts().detach_provider(&d, &token, true, now))
                    .await?;
                // ...and the provider version becomes its own local draft.
                import(shared, rt, &copy, Some(&key), true, imported).await?;
                more = true;
            }
            Plan::Import { copy } => {
                counts[6] += 1;
                let imported = match parsed.remove(&copy.key) {
                    Some(p) => Some(p),
                    None => fetch_draft(shared, rt, adapter, &copy).await?,
                };
                if let Some(imported) = imported {
                    import(shared, rt, &copy, None, false, imported).await?;
                }
                more = true;
            }
        }
    }
    tracing::info!(
        event = "drafts_reconciled",
        account = %rt.alias,
        linked = counts[0],
        deletes = counts[1],
        deleted_elsewhere = counts[2],
        detached = counts[3],
        adopted = counts[4],
        conflicts = counts[5],
        imported = counts[6]
    );
    if more {
        // Queued deletes and imports may enable further steps.
        rt.wake_drafts.notify_one();
    }
    Ok(true)
}

/// A provider draft parsed into draft fields.
struct Imported {
    from: Option<String>,
    to: Vec<EmailAddress>,
    cc: Vec<EmailAddress>,
    bcc: Vec<EmailAddress>,
    subject: String,
    body_text: String,
    body_html: Option<String>,
    message_id: Option<String>,
    in_reply_to: Option<String>,
    references: Vec<String>,
    attachments: Vec<(String, String, Vec<u8>)>,
}

/// Reads (the stored source, else from the provider) and parses one
/// provider draft. `None` when it is gone, too large or unreadable.
async fn fetch_draft(
    shared: &Shared,
    rt: &AccountRuntime,
    _adapter: &Arc<dyn ProviderAdapter>,
    copy: &ProviderDraftMessage,
) -> Result<Option<Imported>, StorageError> {
    let raw = match crate::bodies::raw_for_reply(shared, &copy.message_id).await {
        Ok(r) => r,
        Err(e) => {
            use offtray_contracts::ApiErrorCode;
            if !matches!(
                e.code,
                ApiErrorCode::NotFound | ApiErrorCode::PayloadTooLarge | ApiErrorCode::Unavailable
            ) {
                tracing::info!(event = "draft_import_failed", account = %rt.alias);
                // Try again after the next sync.
                rt.drafts_reconcile.store(true, Ordering::SeqCst);
            }
            return Ok(None);
        }
    };
    let max_bytes = shared.options.max_attachment_bytes;
    let max_count = shared.options.max_draft_attachments;
    let max_total = shared.options.max_draft_attachment_total_bytes;
    let parsed = tokio::task::spawn_blocking(move || {
        let p = parse_message(&raw, &MimeLimits::default()).ok()?;
        let mut attachments = Vec::new();
        let mut total = 0u64;
        for a in p.attachments.iter().filter(|a| !a.inline) {
            let len = a.content.len() as u64;
            if len > max_bytes || attachments.len() >= max_count || total + len > max_total {
                continue;
            }
            total += len;
            attachments.push((a.filename.clone(), a.mime_type.clone(), a.content.to_vec()));
        }
        let h = p.headers;
        Some(Imported {
            from: h.from.first().map(|a| a.address.clone()),
            to: h.to,
            cc: h.cc,
            bcc: h.bcc,
            subject: h.subject.chars().take(998).collect(),
            body_text: p.text.unwrap_or_default().replace("\r\n", "\n"),
            body_html: p
                .html
                .map(|html| sanitize_compose_html(&html))
                .filter(|html| !html.trim().is_empty()),
            message_id: h.message_id,
            in_reply_to: h.in_reply_to,
            references: h.references,
            attachments,
        })
    })
    .await
    .ok()
    .flatten();
    Ok(parsed)
}

fn content_of(
    imported: &Imported,
    identities: &[offtray_contracts::domain::Identity],
    fallback: Option<offtray_contracts::IdentityId>,
) -> Option<DraftContent> {
    let identity = imported
        .from
        .as_deref()
        .and_then(|f| {
            identities
                .iter()
                .find(|i| i.address.eq_ignore_ascii_case(f))
        })
        .map(|i| i.id.clone())
        .or(fallback)
        .or_else(|| identities.first().map(|i| i.id.clone()))?;
    let cap = |v: &[EmailAddress]| v.iter().take(500).cloned().collect::<Vec<_>>();
    Some(DraftContent {
        identity_id: identity,
        to: cap(&imported.to),
        cc: cap(&imported.cc),
        bcc: cap(&imported.bcc),
        subject: imported.subject.clone(),
        body_text: imported.body_text.chars().take(2_000_000).collect(),
        body_html: imported
            .body_html
            .as_ref()
            .map(|h| h.chars().take(4_000_000).collect()),
    })
}

async fn add_attachments(
    shared: &Shared,
    draft: &DraftId,
    parts: Vec<(String, String, Vec<u8>)>,
) -> Result<(), StorageError> {
    for (name, mime, bytes) in parts {
        shared
            .store
            .add_draft_attachment(draft.clone(), None, name, mime, bytes)
            .await?;
    }
    Ok(())
}

async fn adopt(
    shared: &Shared,
    draft: &DraftId,
    copy: &ProviderDraftMessage,
    key: Option<String>,
    imported: Imported,
) -> Result<(), StorageError> {
    let d = draft.clone();
    let current = shared
        .store
        .read(move |rx| {
            let Some(draft) = rx.drafts().get(&d, None)? else {
                return Ok::<_, StorageError>(None);
            };
            let ids = rx.accounts().identities(&draft.account_id)?;
            Ok(Some((draft, ids)))
        })
        .await?;
    let Some((current, identities)) = current else {
        return Ok(());
    };
    let Some(content) = content_of(&imported, &identities, Some(current.identity_id.clone()))
    else {
        return Ok(());
    };
    let (d, linked, mid) = (draft.clone(), copy.key.clone(), imported.message_id.clone());
    let old: Vec<_> = current.attachments.iter().map(|a| a.id.clone()).collect();
    shared
        .store
        .transaction(move |tx| {
            tx.drafts()
                .adopt_provider(&d, &content, &linked, key.as_deref(), mid.as_deref())?;
            for a in &old {
                tx.drafts().remove_attachment(&d, a, None)?;
            }
            Ok::<_, StorageError>(())
        })
        .await?;
    add_attachments(shared, draft, imported.attachments).await
}

async fn import(
    shared: &Shared,
    rt: &AccountRuntime,
    copy: &ProviderDraftMessage,
    key: Option<&str>,
    conflict: bool,
    imported: Imported,
) -> Result<(), StorageError> {
    let a = rt.id.clone();
    let reply_to = imported.in_reply_to.clone();
    let (identities, source) = shared
        .store
        .read(move |rx| {
            let ids = rx.accounts().identities(&a)?;
            let source: Option<MessageId> = match reply_to {
                Some(r) => rx
                    .messages()
                    .by_rfc_message_id(&a, &r)?
                    .into_iter()
                    .map(|m| m.id)
                    .next(),
                None => None,
            };
            Ok::<_, StorageError>((ids, source))
        })
        .await?;
    let Some(content) = content_of(&imported, &identities, None) else {
        return Ok(());
    };
    let Ok(token) = crate::outbox::random_hex(16) else {
        return Ok(());
    };
    let mut input = NewDraft::new(
        rt.id.clone(),
        if source.is_some() || imported.in_reply_to.is_some() {
            DraftKind::Reply
        } else {
            DraftKind::New
        },
        content.identity_id.clone(),
    );
    input.to = content.to;
    input.cc = content.cc;
    input.bcc = content.bcc;
    input.subject = content.subject;
    input.body_text = content.body_text;
    input.body_html = content.body_html;
    input.in_reply_to_message_id = source;
    input.in_reply_to_rfc_id = imported.in_reply_to.clone();
    input.references = imported.references.clone();
    let key = key.map_or_else(|| copy.key.clone(), str::to_owned);
    let linked = copy.key.clone();
    let mid = imported.message_id.clone();
    let created = shared
        .store
        .transaction(move |tx| {
            let d = tx
                .drafts()
                .import(input, &key, mid.as_deref(), &token, conflict)?;
            if key != linked {
                tx.drafts().link_copy(&d.id, &linked, None)?;
            }
            Ok::<_, StorageError>(d)
        })
        .await?;
    add_attachments(shared, &created.id, imported.attachments).await
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn tokens_are_recognised_only_in_offtray_message_ids() {
        let t = "0123456789abcdef0123456789abcdef";
        assert_eq!(token_of(&format!("<{t}.1@example.com>")), Some(t));
        assert_eq!(token_of(&format!("<{t}.42@example.com>")), Some(t));
        assert_eq!(token_of(&format!("<{t}@example.com>")), None);
        assert_eq!(token_of(&format!("<{t}.x@example.com>")), None);
        assert_eq!(token_of("<abc.1@example.com>"), None);
        assert_eq!(token_of("<CAF1234.5678@mail.example.com>"), None);
    }
}
