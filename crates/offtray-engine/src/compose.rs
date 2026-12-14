//! Drafts. Optimistic concurrency by revision, reply/forward prefill from
//! the source message (same account only), identities checked against the
//! account, HTML through the compose sanitizer, attachments in the blob store
//! under caps. Edits of a draft of an account with server drafts schedule a
//! debounced provider save; a discard queues the provider copy's deletion
//! (`drafts_sync`, ADR 0023).

use std::sync::Arc;

use offtray_contracts::Validate;
use offtray_contracts::api::{CreateDraftRequest, UpdateDraftRequest};
use offtray_contracts::domain::{Draft, DraftContent, DraftContentPatch, DraftKind, EmailAddress};
use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::{AttachmentId, DraftId};
use offtray_contracts::{ApiErrorCode, IdentityId};
use offtray_mail::compose::{
    AddressIssueCode, RecipientLimits, ReplyIdentity, ReplyKind, ReplyOptions, ReplySource,
    build_reply_draft, reply_attachment_refs, validate_recipients,
};
use offtray_mail::mime::{MimeLimits, normalize_mime_type, parse_message, sanitize_filename};
use offtray_mail::sanitize::sanitize_compose_html;
use offtray_storage::StorageError;
use offtray_storage::repos::drafts::{DraftUpdate, NewDraft};

use crate::api::{DraftAttachmentUpload, EngineError};
use crate::error::{self, Result};
use crate::events::Affected;
use crate::shared::Shared;

/// Schedules the debounced provider save of `draft` when its account keeps
/// drafts at the provider. Runs inside the edit's transaction.
fn schedule_push(
    tx: &offtray_storage::Tx<'_>,
    draft: &DraftId,
    now: offtray_contracts::ids::Instant,
) -> std::result::Result<(), StorageError> {
    let Some(info) = tx.drafts().sync_info(draft)? else {
        return Ok(());
    };
    let server_drafts = tx
        .accounts()
        .get(&info.account_id)?
        .is_some_and(|a| a.capabilities.server_drafts);
    if !server_drafts || info.send_job_id.is_some() {
        return Ok(());
    }
    tx.drafts().schedule_push(
        draft,
        crate::time::after(now, crate::drafts_sync::PUSH_DEBOUNCE),
        crate::time::after(now, crate::drafts_sync::PUSH_MAX_DELAY),
    )
}

async fn schedule_push_now(shared: &Shared, draft: &DraftId) -> Result<()> {
    let d = draft.clone();
    let now = shared.now();
    shared
        .store
        .transaction(move |tx| schedule_push(tx, &d, now))
        .await?;
    Ok(())
}

fn publish(shared: &Shared, draft: &Draft) {
    crate::drafts_sync::wake(shared, &draft.account_id);
    shared.events.changed(
        ChangeScope::Drafts,
        Some(&draft.account_id),
        &Affected::all(),
    );
    if let Some(c) = &draft.conversation_id {
        let mut a = Affected::new();
        a.add(c);
        shared
            .events
            .changed(ChangeScope::Conversations, Some(&draft.account_id), &a);
    }
    shared.invalidate_counts();
}

/// Draft recipients may be incomplete, but never carry header injection and
/// stay within the limits.
fn check_recipients(to: &[EmailAddress], cc: &[EmailAddress], bcc: &[EmailAddress]) -> Result<()> {
    let v = validate_recipients(to, cc, bcc, RecipientLimits::default());
    if v.too_many {
        return Err(error::invalid("Too many recipients."));
    }
    if v.issues
        .iter()
        .any(|i| i.code == AddressIssueCode::HeaderInjection)
    {
        return Err(error::invalid(
            "A recipient contains a line break or control character.",
        ));
    }
    Ok(())
}

fn clean_html(html: Option<String>) -> Option<String> {
    html.map(|h| sanitize_compose_html(&h))
        .filter(|h| !h.trim().is_empty())
}

fn apply_patch(draft: &mut NewDraft, patch: DraftContentPatch) {
    let DraftContentPatch {
        identity_id,
        to,
        cc,
        bcc,
        subject,
        body_text,
        body_html,
    } = patch;
    if let Some(v) = identity_id {
        draft.identity_id = v;
    }
    if let Some(v) = to {
        draft.to = v;
    }
    if let Some(v) = cc {
        draft.cc = v;
    }
    if let Some(v) = bcc {
        draft.bcc = v;
    }
    if let Some(v) = subject {
        draft.subject = v;
    }
    if let Some(v) = body_text {
        draft.body_text = v;
    }
    if let Some(v) = body_html {
        draft.body_html = v;
    }
}

fn storage_draft_error(e: StorageError) -> EngineError {
    match e {
        StorageError::Validation(_) => error::storage_error(&e),
        other => other.into(),
    }
}

#[allow(clippy::too_many_lines)] // prefill, patch, checks, store: one flow
pub(crate) async fn create_draft(
    shared: &Arc<Shared>,
    request: CreateDraftRequest,
) -> Result<Draft> {
    request.validate().map_err(|e| error::validation(&e))?;
    let account = request.account_id.clone();
    let a = account.clone();
    let source = request.in_reply_to_message_id.clone();
    let (record, identities, source_ok) = shared
        .store
        .read(move |rx| {
            let record = rx.accounts().get(&a)?;
            let identities = rx.accounts().identities(&a)?;
            let source_ok = match &source {
                Some(m) => rx.messages().get(m, Some(&a))?.is_some(),
                None => true,
            };
            Ok::<_, StorageError>((record, identities, source_ok))
        })
        .await?;
    if record.is_none() {
        return Err(error::not_found("Account"));
    }
    let default_identity: IdentityId = identities
        .first()
        .map(|i| i.id.clone())
        .ok_or_else(|| error::invalid("The account has no sending identity."))?;
    let mut draft = NewDraft::new(account.clone(), request.kind, default_identity);
    let mut forward_parts: Vec<(String, String, Vec<u8>)> = Vec::new();
    match request.kind {
        DraftKind::New => {}
        DraftKind::Reply | DraftKind::ReplyAll | DraftKind::Forward => {
            let Some(src) = request.in_reply_to_message_id.clone() else {
                return Err(error::invalid(
                    "Replies and forwards need inReplyToMessageId.",
                ));
            };
            if !source_ok {
                // Another account's message (or none) is never a source.
                return Err(error::not_found("Message"));
            }
            // A message recorded as too expensive to process is not quoted
            // (that would pay its cost again, F-10), even after the
            // cool-down: only opening it retries under the budget, and a
            // success removes the record (I-12).
            let m = src.clone();
            let blocked = shared
                .store
                .read(move |rx| rx.messages().render_block(&m))
                .await?
                .is_some_and(|b| b.sanitizer_version == crate::html_cache::SANITIZER_VERSION);
            if blocked {
                return Err(too_expensive_to_quote());
            }
            let raw = crate::bodies::raw_for_reply(shared, &src).await?;
            let prefs = shared.preferences().await?;
            let reply_identities: Vec<ReplyIdentity> = identities
                .iter()
                .map(|i| ReplyIdentity {
                    id: i.id.clone(),
                    address: i.address.clone(),
                    name: Some(i.name.clone()).filter(|n| !n.is_empty()),
                    is_default: i.is_default,
                })
                .collect();
            let kind = match request.kind {
                DraftKind::Reply => ReplyKind::Reply,
                DraftKind::ReplyAll => ReplyKind::ReplyAll,
                _ => ReplyKind::Forward,
            };
            let timezone = prefs.timezone;
            let max_bytes = shared.options.max_attachment_bytes;
            let max_count = shared.options.max_draft_attachments;
            let max_total = shared.options.max_draft_attachment_total_bytes;
            let job = shared
                .body_work
                .run(
                    shared,
                    &src,
                    crate::body_work::BodyStage::Sanitize,
                    false,
                    move || {
                        let parsed = parse_message(&raw, &MimeLimits::default()).ok()?;
                        let refs = reply_attachment_refs(&parsed);
                        let source = ReplySource::from_parsed(&parsed, &refs);
                        let reply = build_reply_draft(
                            &source,
                            kind,
                            &reply_identities,
                            &ReplyOptions {
                                timezone,
                                ..ReplyOptions::default()
                            },
                        );
                        let mut parts = Vec::new();
                        let mut total = 0u64;
                        for part_ref in &reply.forward_attachments {
                            if let Some(a) =
                                parsed.attachments.iter().find(|a| &a.part_ref == part_ref)
                            {
                                let len = a.content.len() as u64;
                                if len > max_bytes
                                    || parts.len() >= max_count
                                    || total + len > max_total
                                {
                                    continue;
                                }
                                total += len;
                                parts.push((
                                    a.filename.clone(),
                                    a.mime_type.clone(),
                                    a.content.to_vec(),
                                ));
                            }
                        }
                        Some((reply, parts))
                    },
                )
                .await?;
            let crate::body_work::Job::Done(built) = job else {
                return Err(too_expensive_to_quote());
            };
            let Some((reply, parts)) = built else {
                return Err(error::invalid("The source message cannot be read."));
            };
            if let Some(id) = reply.identity_id.clone() {
                draft.identity_id = id;
            }
            draft.to = reply.to;
            draft.cc = reply.cc;
            draft.bcc = reply.bcc;
            draft.subject = reply.subject;
            draft.body_text = if reply.quoted.text.is_empty() {
                String::new()
            } else {
                format!("\n\n{}", reply.quoted.text)
            };
            draft.body_html = (!reply.quoted.html.is_empty())
                .then(|| format!("<p><br></p>{}", reply.quoted.html));
            draft.in_reply_to_message_id = Some(src);
            draft.in_reply_to_rfc_id = reply.in_reply_to;
            draft.references = reply.references;
            forward_parts = parts;
        }
    }
    if let Some(patch) = request.content {
        apply_patch(&mut draft, patch);
    }
    draft.body_html = clean_html(draft.body_html.take());
    check_recipients(&draft.to, &draft.cc, &draft.bcc)?;
    if !identities.iter().any(|i| i.id == draft.identity_id) {
        return Err(error::invalid(
            "The identity does not belong to the account.",
        ));
    }
    let created = shared
        .store
        .transaction(move |tx| tx.drafts().create(draft))
        .await
        .map_err(storage_draft_error)?;
    for (name, mime, bytes) in forward_parts {
        shared
            .store
            .add_draft_attachment(created.id.clone(), None, name, mime, bytes)
            .await?;
    }
    let empty_new = created.kind == DraftKind::New
        && created.to.is_empty()
        && created.cc.is_empty()
        && created.bcc.is_empty()
        && created.subject.is_empty()
        && created.body_text.is_empty()
        && created.body_html.is_none();
    if !empty_new {
        schedule_push_now(shared, &created.id).await?;
    }
    let id = created.id.clone();
    let draft = shared
        .store
        .read(move |rx| rx.drafts().get(&id, None))
        .await?
        .ok_or_else(|| error::not_found("Draft"))?;
    publish(shared, &draft);
    Ok(draft)
}

pub(crate) async fn update_draft(
    shared: &Arc<Shared>,
    id: &DraftId,
    request: UpdateDraftRequest,
) -> Result<Draft> {
    request.validate().map_err(|e| error::validation(&e))?;
    let mut content: DraftContent = request.content;
    content.body_html = clean_html(content.body_html.take());
    check_recipients(&content.to, &content.cc, &content.bcc)?;
    let d = id.clone();
    let expected = request.expected_revision;
    let now = shared.now();
    let draft = shared
        .store
        .transaction(move |tx| {
            if tx.drafts().send_job(&d, None)?.is_some() {
                return Err(error::conflict("The draft is queued for sending."));
            }
            match tx
                .drafts()
                .update(&d, expected, &content, None)
                .map_err(storage_draft_error)?
            {
                DraftUpdate::Updated(_) => {
                    schedule_push(tx, &d, now)?;
                    tx.drafts()
                        .get(&d, None)?
                        .ok_or_else(|| error::not_found("Draft"))
                }
                DraftUpdate::Conflict(current) => {
                    let mut e = error::conflict("The draft changed since it was loaded.");
                    e.current_draft = Some(Box::new(current));
                    Err(e)
                }
                DraftUpdate::NotFound => Err(error::not_found("Draft")),
            }
        })
        .await?;
    publish(shared, &draft);
    Ok(draft)
}

pub(crate) async fn delete_draft(shared: &Arc<Shared>, id: &DraftId) -> Result<()> {
    let d = id.clone();
    let deleted = shared
        .store
        .transaction(move |tx| {
            let Some(draft) = tx.drafts().get(&d, None)? else {
                return Err(error::not_found("Draft"));
            };
            if tx.drafts().send_job(&d, None)?.is_some() {
                return Err(error::conflict("The draft is queued for sending."));
            }
            // The provider copy, if any, is deleted by the drafts worker.
            tx.drafts().discard(&d, None)?;
            Ok::<_, EngineError>(draft)
        })
        .await?;
    publish(shared, &deleted);
    Ok(())
}

pub(crate) async fn add_draft_attachment(
    shared: &Arc<Shared>,
    id: &DraftId,
    upload: DraftAttachmentUpload,
) -> Result<Draft> {
    let size = upload.content.len() as u64;
    if size > shared.options.max_attachment_bytes {
        return Err(EngineError::new(
            ApiErrorCode::PayloadTooLarge,
            "The attachment is too large.",
        ));
    }
    let filename = sanitize_filename(Some(&upload.filename));
    let mime_type = normalize_mime_type(&upload.mime_type)
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    let d = id.clone();
    let (draft, job) = shared
        .store
        .read(move |rx| {
            let draft = rx.drafts().get(&d, None)?;
            let job = match &draft {
                Some(_) => rx.drafts().send_job(&d, None)?,
                None => None,
            };
            Ok::<_, StorageError>((draft, job))
        })
        .await?;
    let draft = draft.ok_or_else(|| error::not_found("Draft"))?;
    if job.is_some() {
        return Err(error::conflict("The draft is queued for sending."));
    }
    if draft.attachments.len() >= shared.options.max_draft_attachments {
        return Err(EngineError::new(
            ApiErrorCode::PayloadTooLarge,
            "The draft has too many attachments.",
        ));
    }
    let total: u64 = draft.attachments.iter().map(|a| a.size_bytes).sum::<u64>() + size;
    if total > shared.options.max_draft_attachment_total_bytes {
        return Err(EngineError::new(
            ApiErrorCode::PayloadTooLarge,
            "The draft's attachments are too large together.",
        ));
    }
    shared
        .store
        .add_draft_attachment(
            id.clone(),
            None,
            filename,
            mime_type,
            upload.content.to_vec(),
        )
        .await?;
    schedule_push_now(shared, id).await?;
    let d = id.clone();
    let draft = shared
        .store
        .read(move |rx| rx.drafts().get(&d, None))
        .await?
        .ok_or_else(|| error::not_found("Draft"))?;
    publish(shared, &draft);
    Ok(draft)
}

pub(crate) async fn remove_draft_attachment(
    shared: &Arc<Shared>,
    id: &DraftId,
    attachment: &AttachmentId,
) -> Result<Draft> {
    let (d, a) = (id.clone(), attachment.clone());
    let now = shared.now();
    let draft = shared
        .store
        .transaction(move |tx| {
            if tx.drafts().send_job(&d, None)?.is_some() {
                return Err(error::conflict("The draft is queued for sending."));
            }
            if !tx.drafts().remove_attachment(&d, &a, None)? {
                return Err(error::not_found("Attachment"));
            }
            schedule_push(tx, &d, now)?;
            tx.drafts()
                .get(&d, None)?
                .ok_or_else(|| error::not_found("Draft"))
        })
        .await?;
    publish(shared, &draft);
    Ok(draft)
}

fn too_expensive_to_quote() -> crate::api::EngineError {
    crate::api::EngineError::new(
        offtray_contracts::ApiErrorCode::Unsupported,
        "This message is too expensive to process, so it cannot be quoted. Write a new message instead, or download the original.",
    )
}
