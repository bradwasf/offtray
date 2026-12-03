//! Sending: `send_draft` builds the message once and queues a durable job;
//! one scheduler claims due jobs atomically and hands them to the provider.
//!
//! State machine (storage `send_jobs`):
//! `undo_window | scheduled --claim (durable)--> sending --> sent | failed | unknown`,
//! `undo_window | scheduled --cancel--> cancelled` (draft restored).
//! `failed` restores the draft; `unknown` is never retried automatically and
//! becomes `sent` when sync finds a message with its Message-ID in Sent.

use std::sync::Arc;

use bytes::Bytes;
use offtray_contracts::Validate;
use offtray_contracts::api::SendDraftRequest;
use offtray_contracts::domain::{OutboxAction, OutboxItem, OutboxStatus};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::{DraftId, Instant, OutboxId};
use offtray_contracts::provider::{
    CancellationToken, Envelope, ProviderError, SendRequest, SendStatus,
};
use offtray_mail::compose::{
    BuildLimits, BuildMimeInput, BuildPurpose, MessageIdChoice, OutgoingAttachment,
    OutgoingIdentity, RecipientLimits, build_mime_message, validate_recipients,
};
use offtray_mail::retry::{RetryDecision, next_retry_delay_with};
use offtray_mail::time::{ScheduledSendDecision, decide_scheduled_send};
use offtray_storage::repos::Placement;
use offtray_storage::repos::queues::{
    EnvelopeRecord, InitialSendStatus, NewSendJob, SendJob, UnknownResolution,
};
use offtray_storage::{BlobKind, StorageError, Tx};
use tokio::task::JoinSet;

use crate::api::EngineError;
use crate::error::{self, Result};
use crate::events::Affected;
use crate::shared::{Shared, random_unit};
use crate::time::after;

/* ================================================================ queueing */

#[allow(clippy::too_many_lines)] // checks, build once, seal, queue: one flow
pub(crate) async fn send_draft(
    shared: &Arc<Shared>,
    draft: &DraftId,
    request: SendDraftRequest,
) -> Result<OutboxItem> {
    request.validate().map_err(|e| error::validation(&e))?;
    let key = request.idempotency_key.clone();
    let existing = shared
        .store
        .read(move |rx| rx.outbox().by_idempotency_key(&key))
        .await?;
    if let Some(job) = existing {
        if job.item.draft_id.as_ref().is_none_or(|d| d == draft) {
            return Ok(job.item);
        }
        return Err(error::conflict(
            "This idempotency key was used for another draft.",
        ));
    }
    let now = shared.now();
    if let Some(at) = request.send_at {
        let ahead = at.duration_since(now).unwrap_or_default();
        if ahead.is_zero() || ahead > std::time::Duration::from_hours(5 * 365 * 24) {
            return Err(error::invalid("sendAt must be in the future."));
        }
    }
    let d = draft.clone();
    let loaded = shared
        .store
        .read(move |rx| {
            let Some(draft) = rx.drafts().get(&d, None)? else {
                return Ok::<_, StorageError>(None);
            };
            let job = rx.drafts().send_job(&d, None)?;
            let threading = rx.drafts().threading(&d, None)?;
            let attachments = rx.drafts().attachment_blobs(&d, None)?;
            let identity = rx
                .accounts()
                .identities(&draft.account_id)?
                .into_iter()
                .find(|i| i.id == draft.identity_id);
            Ok(Some((draft, job, threading, attachments, identity)))
        })
        .await?;
    let Some((current, job, threading, attachments, identity)) = loaded else {
        return Err(error::not_found("Draft"));
    };
    if current.revision != request.expected_revision {
        let mut e = error::conflict("The draft changed since it was loaded.");
        e.current_draft = Some(Box::new(current));
        return Err(e);
    }
    if job.is_some() {
        return Err(error::conflict("The draft is already queued for sending."));
    }
    let identity =
        identity.ok_or_else(|| error::invalid("The draft's sending identity is gone."))?;
    let checked = validate_recipients(
        &current.to,
        &current.cc,
        &current.bcc,
        RecipientLimits::default(),
    );
    if !checked.ok {
        let mut fields: Vec<&str> = checked.issues.iter().map(|i| i.field.as_str()).collect();
        fields.dedup();
        return Err(if checked.total == 0 {
            error::invalid("The message has no recipients.")
        } else if checked.too_many {
            error::invalid("The message has too many recipients.")
        } else {
            error::invalid(format!(
                "Some recipient addresses are invalid ({}).",
                fields.join(", ")
            ))
        });
    }
    // Attachment bytes (bounded by the draft caps).
    let mut parts: Vec<(String, String, Vec<u8>)> = Vec::with_capacity(attachments.len());
    for (meta, blob) in &attachments {
        let bytes = shared
            .store
            .read_blob(blob, shared.options.max_attachment_bytes)
            .await?;
        parts.push((meta.filename.clone(), meta.mime_type.clone(), bytes));
    }
    let threading = threading.unwrap_or(offtray_storage::repos::drafts::DraftThreading {
        in_reply_to_rfc_id: None,
        references: Vec::new(),
        provider_draft_key: None,
    });
    let unique = random_hex(16)?;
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
        let text = Some(current.body_text.as_str())
            .filter(|t| !t.is_empty() || current.body_html.is_none());
        build_mime_message(&BuildMimeInput {
            identity: &from,
            to: &checked.to,
            cc: &checked.cc,
            bcc: &checked.bcc,
            subject: &current.subject,
            text,
            html: current.body_html.as_deref(),
            attachments: &outgoing,
            in_reply_to: threading.in_reply_to_rfc_id.as_deref(),
            references: &threading.references,
            message_id: MessageIdChoice::Generate { unique },
            date: now,
            purpose: BuildPurpose::Transmit,
            limits: BuildLimits::default(),
        })
        .map_err(|e| match e {
            offtray_mail::compose::ComposeError::TooLarge { .. } => EngineError::new(
                offtray_contracts::ApiErrorCode::PayloadTooLarge,
                e.to_string(),
            ),
            _ => error::invalid(format!("The message cannot be built ({}).", e.code())),
        })?
    };
    drop(parts);
    let recipient_count = built.envelope.to.len() as u64;
    let sealed = shared
        .store
        .seal_blob(
            Some(current.account_id.clone()),
            BlobKind::OutboundMessage,
            built.raw,
        )
        .await?;
    let prefs = shared.preferences().await?;
    let (status, send_at) = match request.send_at {
        Some(at) => (InitialSendStatus::Scheduled, at),
        None => (
            InitialSendStatus::UndoWindow,
            after(
                now,
                std::time::Duration::from_secs(u64::from(prefs.undo_send_seconds)),
            ),
        ),
    };
    let job = NewSendJob {
        idempotency_key: request.idempotency_key.clone(),
        account_id: current.account_id.clone(),
        draft_id: Some(draft.clone()),
        send_at,
        status,
        subject: current.subject.clone(),
        recipient_count,
        identity_id: Some(identity.id.clone()),
        rfc_message_id: Some(built.message_id.clone()),
        raw_blob_id: Some(sealed.id().clone()),
        envelope: Some(EnvelopeRecord {
            from: built.envelope.from.clone(),
            to: built.envelope.to.clone(),
        }),
    };
    let d = draft.clone();
    let expected = request.expected_revision;
    let item = shared
        .store
        .transaction(move |tx| {
            if let Some(j) = tx.outbox().by_idempotency_key(&job.idempotency_key)? {
                return Ok::<_, EngineError>(j.item);
            }
            let Some(cur) = tx.drafts().get(&d, None)? else {
                return Err(error::not_found("Draft"));
            };
            if cur.revision != expected {
                let mut e = error::conflict("The draft changed since it was loaded.");
                e.current_draft = Some(Box::new(cur));
                return Err(e);
            }
            if tx.drafts().send_job(&d, None)?.is_some() {
                return Err(error::conflict("The draft is already queued for sending."));
            }
            tx.blobs().register_sealed(&sealed)?;
            let (created, _) = tx.outbox().create(&job)?;
            tx.drafts().set_send_job(&d, Some(&created.item.id))?;
            Ok(created.item)
        })
        .await?;
    tracing::info!(
        event = "send_queued",
        scheduled = request.send_at.is_some(),
        recipients = recipient_count
    );
    shared.events.outbox(item.clone());
    shared.events.changed(
        ChangeScope::Drafts,
        Some(&item.account_id),
        &Affected::all(),
    );
    shared.events.changed(
        ChangeScope::Outbox,
        Some(&item.account_id),
        &Affected::all(),
    );
    shared.invalidate_counts();
    shared.wake_sends.notify_one();
    // A queued draft is not saved at the provider: re-arm the drafts timer.
    crate::drafts_sync::wake(shared, &item.account_id);
    Ok(item)
}

pub(crate) fn random_hex(bytes: usize) -> Result<String> {
    let mut buf = vec![0u8; bytes];
    offtray_security::tokens::fill_random(&mut buf)
        .map_err(|_| error::internal("The random number generator failed."))?;
    Ok(buf
        .iter()
        .fold(String::with_capacity(bytes * 2), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        }))
}

pub(crate) async fn cancel_outbox_item(shared: &Arc<Shared>, id: &OutboxId) -> Result<OutboxItem> {
    let id = id.clone();
    let item = shared
        .store
        .transaction(move |tx| {
            let job = tx.outbox().cancel(&id, None)?;
            let Some(job) = job else {
                return Err(error::conflict(
                    "The message is already being sent and cannot be cancelled.",
                ));
            };
            restore_draft(tx, &job)?;
            release_raw(tx, &job.item.id)?;
            Ok::<_, EngineError>(with_actions(tx, job))
        })
        .await?;
    tracing::info!(event = "send_cancelled");
    publish_job(shared, &item);
    shared.wake_sends.notify_one();
    Ok(item)
}

pub(crate) async fn list_outbox(shared: &Shared) -> Result<Vec<OutboxItem>> {
    Ok(shared
        .store
        .read(|rx| {
            let jobs = rx.outbox().list(None, false)?;
            let mut out = Vec::with_capacity(jobs.len());
            for j in jobs {
                let attached = match &j.item.draft_id {
                    Some(d) => rx.drafts().send_job(d, None)?,
                    None => None,
                };
                let held = is_held(attached.as_ref(), &j);
                out.push(item_with_actions(j, held));
            }
            Ok::<_, StorageError>(out)
        })
        .await?)
}

/// A held scheduled send: `failed`, and its draft still attached to it
/// (a definite failure restores the draft at once).
fn is_held(draft_job: Option<&OutboxId>, job: &SendJob) -> bool {
    job.item.status == OutboxStatus::Failed && draft_job == Some(&job.item.id)
}

/// The owner decisions an item waits for.
fn item_with_actions(job: SendJob, held: bool) -> OutboxItem {
    let mut item = job.item;
    item.actions = match item.status {
        OutboxStatus::Unknown => vec![OutboxAction::MarkSent, OutboxAction::RestoreDraft],
        OutboxStatus::Failed if held => vec![OutboxAction::SendNow, OutboxAction::RestoreDraft],
        _ => Vec::new(),
    };
    item
}

fn with_actions(tx: &Tx<'_>, job: SendJob) -> OutboxItem {
    let held = job
        .item
        .draft_id
        .as_ref()
        .and_then(|d| tx.drafts().send_job(d, None).ok().flatten());
    let held = is_held(held.as_ref(), &job);
    item_with_actions(job, held)
}

/// The sealed raw message of a finished job is not needed any more (an
/// `unknown` send is reconciled by its Message-ID, not its bytes).
fn release_raw(tx: &Tx<'_>, id: &OutboxId) -> std::result::Result<(), StorageError> {
    match tx.outbox().release_raw_blob(id) {
        Ok(_) | Err(StorageError::InvalidState(_) | StorageError::NotFound(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

/// The owner's decision about an item that waits for one: an `unknown` send
/// (`MarkSent`: it went out, the draft is discarded; `RestoreDraft`: the
/// draft returns to Drafts) or a held scheduled send (`SendNow`, or
/// `RestoreDraft`). Nothing is ever retried automatically.
pub(crate) async fn resolve_outbox_item(
    shared: &Arc<Shared>,
    id: &OutboxId,
    action: OutboxAction,
) -> Result<OutboxItem> {
    let id = id.clone();
    let item = shared
        .store
        .transaction(move |tx| {
            let job = tx
                .outbox()
                .get(&id, None)?
                .ok_or_else(|| error::not_found("Outbox item"))?;
            let current = with_actions(tx, job.clone());
            if !current.actions.contains(&action) {
                return Err(error::conflict(
                    "This message does not wait for that decision (any more).",
                ));
            }
            let item = match action {
                OutboxAction::MarkSent => {
                    let done = tx.outbox().resolve_unknown(&id, UnknownResolution::Sent)?;
                    delete_sent_draft(tx, &done)?;
                    release_raw(tx, &id)?;
                    with_actions(tx, done)
                }
                OutboxAction::RestoreDraft => {
                    let done = tx.outbox().restore(&id)?;
                    restore_draft(tx, &done)?;
                    release_raw(tx, &id)?;
                    with_actions(tx, done)
                }
                OutboxAction::SendNow => {
                    let again = tx.outbox().retry_failed(&id, None)?;
                    with_actions(tx, again)
                }
            };
            Ok::<_, EngineError>(item)
        })
        .await?;
    tracing::info!(event = "send_resolved_by_owner", action = ?action);
    publish_job(shared, &item);
    shared.wake_sends.notify_one();
    Ok(item)
}

fn publish_job(shared: &Shared, item: &OutboxItem) {
    shared.events.outbox(item.clone());
    shared.events.changed(
        ChangeScope::Outbox,
        Some(&item.account_id),
        &Affected::all(),
    );
    shared.events.changed(
        ChangeScope::Drafts,
        Some(&item.account_id),
        &Affected::all(),
    );
    shared.invalidate_counts();
    // A sent draft's provider copy is deleted by the drafts worker.
    crate::drafts_sync::wake(shared, &item.account_id);
}

/// The draft of a job that did not go out returns to the drafts.
fn restore_draft(tx: &Tx<'_>, job: &SendJob) -> std::result::Result<(), StorageError> {
    if let Some(d) = &job.item.draft_id
        && tx.drafts().send_job(d, None).ok().flatten().as_ref() == Some(&job.item.id)
    {
        tx.drafts().set_send_job(d, None)?;
    }
    Ok(())
}

/// The draft of a job that went out is deleted, and its provider copy is
/// queued for deletion (once; ADR 0023).
fn delete_sent_draft(tx: &Tx<'_>, job: &SendJob) -> std::result::Result<(), StorageError> {
    if let Some(d) = &job.item.draft_id
        && tx.drafts().send_job(d, None).ok().flatten().as_ref() == Some(&job.item.id)
    {
        tx.drafts().discard(d, None)?;
    }
    Ok(())
}

/// An `unknown` send whose Message-ID showed up in Sent did go out.
pub(crate) fn resolve_unknown_as_sent(
    tx: &Tx<'_>,
    job: &SendJob,
) -> std::result::Result<Option<OutboxItem>, StorageError> {
    match tx
        .outbox()
        .resolve_unknown(&job.item.id, UnknownResolution::Sent)
    {
        Ok(j) => {
            delete_sent_draft(tx, &j)?;
            release_raw(tx, &j.item.id)?;
            tracing::info!(event = "send_unknown_resolved_sent");
            Ok(Some(j.item))
        }
        Err(StorageError::InvalidState(_) | StorageError::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/* =============================================================== scheduler */

pub(crate) async fn send_scheduler(shared: Arc<Shared>, root: CancellationToken) {
    let mut running: JoinSet<()> = JoinSet::new();
    loop {
        // Hand every due job to a sender (bounded concurrency).
        loop {
            while running.try_join_next().is_some() {}
            let permit = tokio::select! {
                () = root.cancelled() => {
                    drain(&mut running).await;
                    return;
                }
                p = Arc::clone(&shared.send_slots).acquire_owned() => match p {
                    Ok(p) => p,
                    Err(_) => return,
                },
            };
            let claimed = shared
                .store
                .transaction(|tx| {
                    let Some(peek) = tx.outbox().next_due()? else {
                        return Ok::<_, StorageError>(None);
                    };
                    Ok(tx
                        .outbox()
                        .claim_due()?
                        .map(|job| (peek.item.status, peek.item.id == job.item.id, job)))
                })
                .await;
            match claimed {
                Ok(Some((previous, same, job))) => {
                    let previous = if same {
                        previous
                    } else {
                        OutboxStatus::UndoWindow
                    };
                    publish_job(&shared, &job.item);
                    let s = Arc::clone(&shared);
                    let token = root.child_token();
                    running.spawn(async move {
                        let _permit = permit;
                        deliver(&s, job, previous, &token).await;
                    });
                }
                Ok(None) => break,
                Err(StorageError::Closed) => {
                    drain(&mut running).await;
                    return;
                }
                Err(e) => {
                    tracing::warn!(event = "send_claim_failed", code = e.code());
                    break;
                }
            }
        }
        let next = shared
            .store
            .read(|rx| rx.outbox().next_send_at())
            .await
            .ok()
            .flatten();
        let timer = async {
            match next {
                Some(at) => shared.sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = root.cancelled() => {
                drain(&mut running).await;
                return;
            }
            () = shared.wake_sends.notified() => {}
            () = timer => {}
            Some(_) = running.join_next(), if !running.is_empty() => {}
        }
    }
}

async fn drain(running: &mut JoinSet<()>) {
    while let Some(r) = running.join_next().await {
        if let Err(e) = r
            && e.is_panic()
        {
            tracing::error!(event = "send_task_panicked");
        }
    }
}

/// What happened to a claimed job.
enum Verdict {
    Sent,
    /// Definitely not sent; the draft is restored.
    Failed(ErrorCategory, String),
    /// Nothing was submitted; try again at this time.
    Retry(ErrorCategory, String, Instant),
    /// The provider may have accepted it. Never retried automatically.
    Unknown(ErrorCategory, String),
    /// A scheduled send whose time passed long ago (the server was
    /// offline): held for the owner, the draft stays attached.
    Held(String),
}

async fn deliver(
    shared: &Arc<Shared>,
    job: SendJob,
    previous: OutboxStatus,
    cancel: &CancellationToken,
) {
    let now = shared.now();
    let verdict = if previous == OutboxStatus::Scheduled
        && matches!(
            decide_scheduled_send(job.item.send_at, now, shared.options.scheduled_send_grace),
            ScheduledSendDecision::HoldForConfirmation { .. }
        ) {
        tracing::info!(event = "send_held_overdue");
        Verdict::Held(
            "The scheduled time passed while the server was offline. Send it now or return it to your drafts.".to_owned(),
        )
    } else {
        attempt(shared, &job, cancel).await
    };
    record(shared, &job, verdict).await;
}

#[allow(clippy::too_many_lines)] // every outcome of one send, in one place
async fn attempt(shared: &Arc<Shared>, job: &SendJob, cancel: &CancellationToken) -> Verdict {
    let account = job.item.account_id.clone();
    let Some(rt) = shared.runtime(&account) else {
        return Verdict::Retry(
            ErrorCategory::Transient,
            "The account is not running.".to_owned(),
            after(shared.now(), std::time::Duration::from_mins(1)),
        );
    };
    let (Some(blob), Some(envelope), Some(identity), Some(message_id)) = (
        job.raw_blob_id.clone(),
        job.envelope.clone(),
        job.identity_id.clone(),
        job.rfc_message_id.clone(),
    ) else {
        return Verdict::Failed(
            ErrorCategory::Permanent,
            "The queued message is incomplete.".to_owned(),
        );
    };
    let a = account.clone();
    let identity_key = match shared
        .store
        .read(move |rx| rx.accounts().identity_key(&a, &identity))
        .await
    {
        Ok(Some(k)) => k,
        Ok(None) => {
            return Verdict::Failed(
                ErrorCategory::Permanent,
                "The sending identity no longer exists.".to_owned(),
            );
        }
        Err(_) => {
            return Verdict::Retry(
                ErrorCategory::Transient,
                "The local store failed.".to_owned(),
                after(shared.now(), std::time::Duration::from_secs(30)),
            );
        }
    };
    let raw = match shared
        .store
        .read_blob(
            &blob,
            shared.options.max_message_bytes.max(32 * 1024 * 1024),
        )
        .await
    {
        Ok(r) => Bytes::from(r),
        Err(_) => {
            return Verdict::Failed(
                ErrorCategory::Permanent,
                "The queued message could not be read.".to_owned(),
            );
        }
    };
    let adapter = match rt.adapter(shared, cancel).await {
        Ok(a) => a,
        Err(e) => return before_submission(shared, job, &e),
    };
    let request = SendRequest {
        raw,
        envelope: Envelope {
            from: envelope.from,
            to: envelope.to,
        },
        identity_key,
        draft_key: None,
        message_id,
    };
    let started = std::time::Instant::now();
    // No engine timeout here: an abandoned send would be ambiguous. The
    // adapter's own network timeouts apply.
    let result = adapter.send(request, cancel).await;
    tracing::info!(
        event = "send_attempt",
        account = %rt.alias,
        ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
    );
    match result {
        Ok(outcome) => match outcome.status {
            SendStatus::Accepted => {
                rt.wake_sync.notify_one();
                Verdict::Sent
            }
            SendStatus::Rejected => {
                let (c, m) = outcome.error.map_or(
                    (
                        ErrorCategory::Permanent,
                        "The provider refused the message.".to_owned(),
                    ),
                    |e| (e.category, error::redact(&e.message)),
                );
                Verdict::Failed(c, m)
            }
            SendStatus::Unknown => {
                rt.wake_sync.notify_one();
                let m = outcome.error.map_or_else(
                    || "The provider may have accepted the message.".to_owned(),
                    |e| error::redact(&e.message),
                );
                Verdict::Unknown(ErrorCategory::Ambiguous, m)
            }
        },
        Err(e) if e.category == ErrorCategory::Ambiguous && !e.is_cancelled() => {
            Verdict::Unknown(ErrorCategory::Ambiguous, error::redact(&e.message))
        }
        Err(e) => before_submission(shared, job, &e),
    }
}

/// `Err` from the adapter means nothing was submitted.
fn before_submission(shared: &Shared, job: &SendJob, e: &ProviderError) -> Verdict {
    if e.is_cancelled() {
        // Shutdown: try again at the original time on the next start.
        return Verdict::Retry(
            ErrorCategory::Transient,
            "Sending was interrupted.".to_owned(),
            job.item.send_at,
        );
    }
    let mut rng = random_unit;
    match next_retry_delay_with(
        job.attempts.saturating_sub(1),
        e.category,
        e.retry_after,
        &mut rng,
        &shared.options.retry_policy,
    ) {
        RetryDecision::Retry { delay } => Verdict::Retry(
            e.category,
            error::redact(&e.message),
            after(shared.now(), delay),
        ),
        RetryDecision::Reconcile { .. } | RetryDecision::Stop { .. } => {
            Verdict::Failed(e.category, error::redact(&e.message))
        }
    }
}

async fn record(shared: &Arc<Shared>, job: &SendJob, verdict: Verdict) {
    let Some(token) = job.claim_token.clone() else {
        return;
    };
    let j = job.clone();
    let label = match &verdict {
        Verdict::Sent => "sent",
        Verdict::Failed(..) => "failed",
        Verdict::Retry(..) => "retry",
        Verdict::Unknown(..) => "unknown",
        Verdict::Held(..) => "held",
    };
    let r = shared
        .store
        .transaction(move |tx| {
            let id = &j.item.id;
            let item = match verdict {
                Verdict::Sent => {
                    let done = tx.outbox().mark_sent(id, &token)?;
                    delete_sent_draft(tx, &done)?;
                    release_raw(tx, id)?;
                    done.item
                }
                Verdict::Failed(category, message) => {
                    let done = tx.outbox().mark_failed(id, &token, category, &message)?;
                    restore_draft(tx, &done)?;
                    release_raw(tx, id)?;
                    done.item
                }
                Verdict::Held(message) => {
                    // The draft stays attached: the owner decides.
                    let done =
                        tx.outbox()
                            .mark_failed(id, &token, ErrorCategory::Permanent, &message)?;
                    with_actions(tx, done)
                }
                Verdict::Retry(category, message, at) => {
                    tx.outbox().mark_failed(id, &token, category, &message)?;
                    tx.outbox().retry_failed(id, Some(at))?.item
                }
                Verdict::Unknown(category, message) => {
                    let done = tx.outbox().mark_unknown(id, &token, category, &message)?;
                    // The Sent copy may already be here (sync ran meanwhile).
                    if sent_copy_present(tx, &done)? {
                        resolve_unknown_as_sent(tx, &done)?.unwrap_or(done.item)
                    } else {
                        with_actions(tx, done)
                    }
                }
            };
            Ok::<_, StorageError>(item)
        })
        .await;
    match r {
        Ok(item) => {
            tracing::info!(event = "send_finished", outcome = label);
            publish_job(shared, &item);
        }
        Err(e) => tracing::warn!(event = "send_record_failed", code = e.code()),
    }
    shared.wake_sends.notify_one();
}

fn sent_copy_present(tx: &Tx<'_>, job: &SendJob) -> std::result::Result<bool, StorageError> {
    let Some(rfc) = &job.rfc_message_id else {
        return Ok(false);
    };
    for m in tx.messages().by_rfc_message_id(&job.item.account_id, rfc)? {
        if tx
            .messages()
            .local_state(&m.id, None)?
            .is_some_and(|s| s.placement == Placement::Sent)
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// At startup: jobs left `sending` by a previous process become `unknown`.
pub(crate) async fn recover(shared: &Shared) -> Result<Vec<OutboxItem>> {
    let jobs = shared
        .store
        .transaction(|tx| tx.outbox().recover_interrupted(std::time::Duration::ZERO))
        .await?;
    Ok(jobs.into_iter().map(|j| j.item).collect())
}
