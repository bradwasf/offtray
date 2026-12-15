//! Message bodies: fetched on demand (`fetch_raw` never marks read), the raw
//! source sealed into the blob store, parsed with `offtray-mail`, stored
//! (text, ORIGINAL html, raw headers, attachment metadata, delivered-to) and
//! indexed; HTML is sanitized only at read time. A background prefetch with
//! bounded concurrency keeps recent bodies local for search and snippets.

use std::collections::HashMap;
use std::sync::Arc;

use bytes::Bytes;
use offtray_contracts::api::RawHeaders;
use offtray_contracts::domain::{AttachmentMeta, BodyNotice, BodyState, MessageBody, RemoteImages};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::events::ChangeScope;
use offtray_contracts::ids::{AccountId, AttachmentId, Instant, MessageId};
use offtray_contracts::provider::{CancellationToken, ProviderError};
use offtray_mail::mime::{
    MailParseError, MimeLimits, classify_attachment, make_snippet, normalize_mime_type,
    parse_message, sanitize_filename,
};
use offtray_mail::sanitize::{InlineImages, SanitizeEmailOptions, sanitize_email_html};
use offtray_storage::repos::messages::{AttachmentInput, BodyInput, DerivedPatch, RenderBlock};
use offtray_storage::{BlobKind, SealedBlob, StorageError};
use tokio::task::JoinSet;

use crate::api::AttachmentContent;
use crate::body_work::{BodyStage, Job};
use crate::error::{self, Result};
use crate::events::Affected;
use crate::shared::{Shared, with_timeout};
use crate::time::after;

/// Snippet length in grapheme clusters.
const SNIPPET_GRAPHEMES: usize = 200;
/// Messages examined per prefetch round and account.
const PREFETCH_BATCH: u32 = 8;

fn limits(shared: &Shared) -> MimeLimits {
    MimeLimits {
        max_raw_bytes: usize::try_from(shared.options.max_message_bytes).unwrap_or(usize::MAX),
        ..MimeLimits::default()
    }
}

/// Everything derived from one parse, owned.
struct Parsed {
    body: BodyInput,
    attachments: Vec<AttachmentInput>,
    delivered_to: Vec<String>,
    snippet: String,
}

fn parse_owned(raw: &[u8], limits: &MimeLimits) -> std::result::Result<Parsed, MailParseError> {
    let p = parse_message(raw, limits)?;
    let truncated = p.truncated.text || p.truncated.html;
    let snippet = make_snippet(p.text.as_deref(), p.html.as_deref(), SNIPPET_GRAPHEMES);
    let attachments = p
        .attachments
        .iter()
        .map(|a| AttachmentInput {
            filename: a.filename.clone(),
            mime_type: a.mime_type.clone(),
            size_bytes: a.size_bytes,
            inline: a.inline,
            content_id: a.content_id.clone(),
            part_ref: a.part_ref.clone(),
            preview: a.preview,
            blob_id: None,
        })
        .collect();
    let mut delivered_to: Vec<String> = Vec::new();
    for v in p
        .headers
        .delivered_to
        .iter()
        .chain(&p.headers.x_original_to)
        .chain(&p.headers.envelope_to)
    {
        delivered_to.push(v.trim().to_lowercase());
    }
    Ok(Parsed {
        body: BodyInput {
            search_text: if p.text_from_html {
                p.text.clone()
            } else {
                None
            },
            text: if p.text_from_html { None } else { p.text },
            html: p.html,
            raw_headers: Some(p.raw_headers),
            truncated,
            body_state: Some(BodyState::Ready),
        },
        attachments,
        delivered_to,
        snippet,
    })
}

/// Where a message's account and key are.
struct Located {
    account: AccountId,
    key: String,
    size: u64,
    state: BodyState,
    has_body: bool,
    raw_blob: Option<offtray_storage::BlobId>,
    snippet_empty: bool,
}

async fn locate(shared: &Shared, id: &MessageId) -> Result<Located> {
    let m = id.clone();
    shared
        .store
        .read(move |rx| {
            let Some(s) = rx.messages().get(&m, None)? else {
                return Ok::<_, StorageError>(None);
            };
            let Some((account, key)) = rx.messages().key_of(&m, None)? else {
                return Ok(None);
            };
            Ok(Some(Located {
                account,
                key,
                size: s.size_bytes,
                state: s.body_state,
                has_body: rx.messages().body(&m, None)?.is_some(),
                raw_blob: rx.messages().raw_blob_id(&m, None)?,
                snippet_empty: s.snippet.trim().is_empty(),
            }))
        })
        .await?
        .ok_or_else(|| error::not_found("Message"))
}

/// Fetches the raw source from the provider (bounded concurrency).
async fn fetch_raw(
    shared: &Shared,
    account: &AccountId,
    key: &str,
    cancel: &CancellationToken,
) -> std::result::Result<Bytes, ProviderError> {
    let rt = shared
        .runtime(account)
        .ok_or_else(|| ProviderError::transient("The account is not running."))?;
    let _slot = shared
        .fetch_slots
        .acquire()
        .await
        .map_err(|_| ProviderError::cancelled())?;
    let adapter = rt.adapter(shared, cancel).await?;
    let key = key.to_owned();
    with_timeout(shared, cancel, |t| async move {
        adapter.fetch_raw(&key, &t).await
    })
    .await
}

fn root(shared: &Shared) -> CancellationToken {
    shared
        .root_token()
        .map_or_else(CancellationToken::new, |t| t.child_token())
}

/// Outcome of making sure a body is stored.
enum Ensured {
    Ready,
    TooLarge,
    Unreadable,
    /// Parsing exceeded the work budget (recorded; retried only after the
    /// cool-down, see `body_work.rs`).
    TooExpensive,
}

async fn mark_state(shared: &Shared, id: &MessageId, state: BodyState) -> Result<()> {
    let m = id.clone();
    shared
        .store
        .transaction(move |tx| {
            tx.messages().update_derived(
                &m,
                &DerivedPatch {
                    body_state: Some(state),
                    ..DerivedPatch::default()
                },
                None,
            )
        })
        .await?;
    Ok(())
}

/// Stores the parsed body of `id` unless it is already there.
async fn ensure_body(
    shared: &Shared,
    id: &MessageId,
    cancel: &CancellationToken,
) -> Result<Ensured, BodyError> {
    let loc = locate(shared, id).await.map_err(BodyError::Engine)?;
    if loc.has_body {
        return Ok(Ensured::Ready);
    }
    if loc.state == BodyState::TooLarge || loc.size > shared.options.max_message_bytes {
        mark_state(shared, id, BodyState::TooLarge)
            .await
            .map_err(BodyError::Engine)?;
        return Ok(Ensured::TooLarge);
    }
    let (raw, sealed) = if let Some(b) = &loc.raw_blob {
        let raw = shared
            .store
            .read_blob(b, shared.options.max_message_bytes)
            .await
            .map_err(|e| BodyError::Engine(e.into()))?;
        (Bytes::from(raw), None)
    } else {
        let raw = fetch_raw(shared, &loc.account, &loc.key, cancel)
            .await
            .map_err(BodyError::Provider)?;
        if raw.len() as u64 > shared.options.max_message_bytes {
            mark_state(shared, id, BodyState::TooLarge)
                .await
                .map_err(BodyError::Engine)?;
            return Ok(Ensured::TooLarge);
        }
        let sealed = shared
            .store
            .seal_blob(
                Some(loc.account.clone()),
                BlobKind::RawMessage,
                raw.to_vec(),
            )
            .await
            .map_err(|e| BodyError::Engine(e.into()))?;
        (raw, Some(sealed))
    };
    let lim = limits(shared);
    let job = shared
        .body_work
        .run(shared, id, BodyStage::Parse, false, move || {
            parse_owned(&raw, &lim)
        })
        .await
        .map_err(BodyError::Engine)?;
    let Job::Done(parsed) = job else {
        store_raw_only(shared, id, sealed).await?;
        mark_state(shared, id, BodyState::Error)
            .await
            .map_err(BodyError::Engine)?;
        return Ok(Ensured::TooExpensive);
    };
    let parsed = match parsed {
        Ok(p) => p,
        Err(MailParseError::TooLarge) => {
            store_raw_only(shared, id, sealed).await?;
            mark_state(shared, id, BodyState::TooLarge)
                .await
                .map_err(BodyError::Engine)?;
            return Ok(Ensured::TooLarge);
        }
        Err(e) => {
            tracing::info!(event = "body_unparseable", code = e.code());
            store_raw_only(shared, id, sealed).await?;
            mark_state(shared, id, BodyState::Error)
                .await
                .map_err(BodyError::Engine)?;
            return Ok(Ensured::Unreadable);
        }
    };
    store_parsed(shared, id, &loc, sealed, parsed)
        .await
        .map_err(BodyError::Engine)?;
    Ok(Ensured::Ready)
}

async fn store_raw_only(
    shared: &Shared,
    id: &MessageId,
    sealed: Option<SealedBlob>,
) -> Result<(), BodyError> {
    let Some(sealed) = sealed else {
        return Ok(());
    };
    let m = id.clone();
    shared
        .store
        .transaction(move |tx| {
            tx.blobs().register_sealed(&sealed)?;
            tx.messages().set_raw_blob(&m, Some(sealed.id()), None)
        })
        .await
        .map_err(|e| BodyError::Engine(e.into()))
}

async fn store_parsed(
    shared: &Shared,
    id: &MessageId,
    loc: &Located,
    sealed: Option<SealedBlob>,
    parsed: Parsed,
) -> Result<()> {
    let item = Prepared {
        id: id.clone(),
        account: loc.account.clone(),
        snippet_empty: loc.snippet_empty,
        parsed,
    };
    shared
        .store
        .transaction(move |tx| write_parsed(tx, &item, sealed.as_ref()))
        .await?;
    // A (re)stored body: no sanitized copy of an older one may be served.
    shared.html_cache.forget(id);
    Ok(())
}

/// A parsed body waiting to be stored.
struct Prepared {
    id: MessageId,
    account: AccountId,
    snippet_empty: bool,
    parsed: Parsed,
}

fn write_parsed(
    tx: &offtray_storage::Tx<'_>,
    item: &Prepared,
    sealed: Option<&SealedBlob>,
) -> std::result::Result<(), StorageError> {
    let m = &item.id;
    let parsed = &item.parsed;
    if tx.messages().key_of(m, None)?.is_none() {
        // Removed by a sync meanwhile; a sealed copy is swept as an orphan.
        return Ok(());
    }
    if let Some(s) = sealed {
        tx.blobs().register_sealed(s)?;
        tx.messages().set_raw_blob(m, Some(s.id()), None)?;
    }
    if tx.messages().body(m, None)?.is_some() {
        // Stored meanwhile (prefetch and an open raced): keep the first copy,
        // so attachment ids handed out stay valid.
        return Ok(());
    }
    tx.messages().put_body(m, &parsed.body, None)?;
    tx.messages()
        .set_attachments(m, &parsed.attachments, None)?;
    // A receiving alias counts only when it is one of the account's identities.
    let identities: Vec<String> = tx
        .accounts()
        .identities(&item.account)?
        .into_iter()
        .map(|i| i.address.to_lowercase())
        .collect();
    let delivered_to = parsed
        .delivered_to
        .iter()
        .find(|d| identities.contains(d))
        .cloned();
    tx.messages().update_derived(
        m,
        &DerivedPatch {
            snippet: (item.snippet_empty && !parsed.snippet.is_empty())
                .then(|| parsed.snippet.clone()),
            has_attachments: None,
            body_state: Some(BodyState::Ready),
            delivered_to: delivered_to.map(Some),
        },
        None,
    )
}

/// Prefetch: fetches and parses without sealing the raw source (it is
/// sealed when the owner opens the message). `None` when there is nothing
/// to store (already there, too large, unreadable: the state records why).
async fn prepare(
    shared: &Shared,
    id: &MessageId,
    cancel: &CancellationToken,
) -> Result<Option<Prepared>, BodyError> {
    let loc = locate(shared, id).await.map_err(BodyError::Engine)?;
    if loc.has_body {
        return Ok(None);
    }
    if loc.size > shared.options.max_message_bytes {
        mark_state(shared, id, BodyState::TooLarge)
            .await
            .map_err(BodyError::Engine)?;
        return Ok(None);
    }
    let raw = fetch_raw(shared, &loc.account, &loc.key, cancel)
        .await
        .map_err(BodyError::Provider)?;
    let lim = limits(shared);
    // Same pool and budget as opening a message, one worker at most; a
    // saturated pool is a transient condition (prefetch backs off), an
    // overrun is recorded and the message is never prefetched again.
    let job = shared
        .body_work
        .run(shared, id, BodyStage::Parse, true, move || {
            parse_owned(&raw, &lim)
        })
        .await
        .map_err(|_| BodyError::Provider(ProviderError::transient("Body work is saturated.")))?;
    let Job::Done(parsed) = job else {
        mark_state(shared, id, BodyState::Error)
            .await
            .map_err(BodyError::Engine)?;
        return Ok(None);
    };
    match parsed {
        Ok(parsed) => Ok(Some(Prepared {
            id: id.clone(),
            account: loc.account,
            snippet_empty: loc.snippet_empty,
            parsed,
        })),
        Err(e) => {
            let state = if e == MailParseError::TooLarge {
                BodyState::TooLarge
            } else {
                BodyState::Error
            };
            mark_state(shared, id, state)
                .await
                .map_err(BodyError::Engine)?;
            Ok(None)
        }
    }
}

/// A failure while fetching a body: provider errors keep their category.
enum BodyError {
    Engine(crate::api::EngineError),
    Provider(ProviderError),
}

impl From<BodyError> for crate::api::EngineError {
    fn from(e: BodyError) -> Self {
        match e {
            BodyError::Engine(e) => e,
            BodyError::Provider(p) => error::provider_error(&p),
        }
    }
}

/* ================================================================ reading */

/// The body of a message for display. A message recorded as too expensive
/// to process answers its plain-text fallback at once until the cool-down
/// has passed; otherwise one computation per (message, mode) runs in a task
/// of its own and callers wait at most the work budget (F-10, I-12; see
/// `body_work.rs`).
pub(crate) async fn message_body(
    shared: &Arc<Shared>,
    id: &MessageId,
    remote_images: bool,
) -> Result<MessageBody> {
    let retry = match blocked(shared, id).await? {
        Blocked::No => None,
        Blocked::Yes(fallback) => return Ok(fallback),
        Blocked::Retry(expired) => Some(expired),
    };
    let s = Arc::clone(shared);
    let m = id.clone();
    shared
        .body_work
        .single_flight(
            shared.options.body_budget,
            (id.clone(), remote_images),
            move || async move {
                let body = compute_body(&s, &m, remote_images).await?;
                if let Some(expired) = retry
                    && body.notice.is_none()
                {
                    // The other remote-images mode can overrun during this
                    // retry. Compare and clear in the same write transaction
                    // so a success only removes the record it retried.
                    let c = m.clone();
                    if let Err(e) = s
                        .store
                        .transaction(move |tx| {
                            let messages = tx.messages();
                            if messages.render_block(&c)? == Some(expired) {
                                messages.clear_render_block(&c)?;
                            }
                            Ok::<_, StorageError>(())
                        })
                        .await
                    {
                        tracing::warn!(event = "body_render_block_clear_failed", code = e.code());
                    }
                }
                Ok(body)
            },
        )
        .await
}

/// What the record of a budget overrun means for opening a message now.
enum Blocked {
    /// No record for the current sanitizer version (an older version's
    /// record is ignored: it may cope).
    No,
    /// Recorded within the cool-down: the plain-text fallback, at once.
    Yes(MessageBody),
    /// The cool-down has passed: run the work again under the budget. An
    /// overrun restarts the record (so the retry is paid at most once per
    /// cool-down and mode: concurrent opens share one computation); a
    /// success removes it; a failure before any work (pool busy, provider
    /// error) leaves it expired, so the next open retries.
    Retry(RenderBlock),
}

/// Both times come from the store's (injected) clock.
async fn blocked(shared: &Shared, id: &MessageId) -> Result<Blocked> {
    let version = crate::html_cache::SANITIZER_VERSION;
    let cool_down = crate::body_work::OVERRUN_RETRY_AFTER;
    let m = id.clone();
    Ok(shared
        .store
        .read(move |rx| {
            let Some(block) = rx
                .messages()
                .render_block(&m)?
                .filter(|b| b.sanitizer_version == version)
            else {
                return Ok::<_, StorageError>(Blocked::No);
            };
            if rx.now() >= after(block.recorded_at, cool_down) {
                return Ok(Blocked::Retry(block));
            }
            let text = rx.messages().body(&m, None)?.and_then(|b| b.text);
            Ok(Blocked::Yes(too_expensive(&m, text)))
        })
        .await?)
}

fn too_expensive(id: &MessageId, text: Option<String>) -> MessageBody {
    MessageBody {
        message_id: id.clone(),
        html: None,
        text,
        blocked_remote_images: 0,
        remote_images_loaded: false,
        truncated: false,
        notice: Some(BodyNotice::TooExpensive),
    }
}

#[allow(clippy::too_many_lines)] // one linear read path: ensure, load, cache, sanitize
async fn compute_body(
    shared: &Arc<Shared>,
    id: &MessageId,
    remote_images: bool,
) -> Result<MessageBody> {
    let cancel = root(shared);
    let ensured = ensure_body(shared, id, &cancel).await?;
    match ensured {
        Ensured::TooExpensive => return Ok(too_expensive(id, None)),
        Ensured::TooLarge => {
            return Ok(MessageBody {
                message_id: id.clone(),
                html: None,
                text: None,
                blocked_remote_images: 0,
                remote_images_loaded: false,
                truncated: true,
                notice: None,
            });
        }
        Ensured::Unreadable => {
            return Ok(MessageBody {
                message_id: id.clone(),
                html: None,
                text: None,
                blocked_remote_images: 0,
                remote_images_loaded: false,
                truncated: false,
                notice: None,
            });
        }
        Ensured::Ready => {}
    }
    let m = id.clone();
    let (stored, inline_ids) = shared
        .store
        .read(move |rx| {
            let body = rx.messages().body(&m, None)?;
            let inline: usize = rx
                .messages()
                .get(&m, None)?
                .map_or(0, |s| s.attachments.iter().filter(|a| a.inline).count());
            Ok::<_, StorageError>((body, inline))
        })
        .await?;
    let stored = stored.ok_or_else(|| error::not_found("Message body"))?;
    let prefs = shared.preferences().await?;
    let allow_remote = remote_images && prefs.remote_images != RemoteImages::Never;
    let Some(html) = stored.unsafe_html.clone() else {
        return Ok(MessageBody {
            message_id: id.clone(),
            html: None,
            text: stored.text,
            blocked_remote_images: 0,
            remote_images_loaded: false,
            truncated: stored.truncated,
            notice: None,
        });
    };
    // Inline (cid:) images need the parts: parse the sealed source again.
    let raw = if inline_ids > 0 && html.to_ascii_lowercase().contains("cid:") {
        load_raw(shared, id, &cancel).await.ok()
    } else {
        None
    };
    if let Some(hit) = shared.html_cache.get(id, allow_remote, &html) {
        return Ok(MessageBody {
            message_id: id.clone(),
            html: Some(hit.html),
            text: stored.text,
            blocked_remote_images: hit.blocked_remote_images,
            remote_images_loaded: allow_remote,
            truncated: stored.truncated || hit.truncated,
            notice: None,
        });
    }
    let source = html.clone();
    let lim = limits(shared);
    let job = shared
        .body_work
        .run(shared, id, BodyStage::Sanitize, false, move || {
            let parsed = raw.as_ref().and_then(|r| parse_message(r, &lim).ok());
            let inline = parsed.as_ref().map_or_else(InlineImages::new, |p| {
                InlineImages::from_attachments(&p.attachments)
            });
            let options = SanitizeEmailOptions {
                allow_remote_images: allow_remote,
                inline_images: inline,
                ..SanitizeEmailOptions::default()
            };
            sanitize_email_html(&html, &options)
        })
        .await?;
    let Job::Done(sanitized) = job else {
        return Ok(too_expensive(id, stored.text));
    };
    shared.html_cache.put(
        id,
        allow_remote,
        &source,
        crate::html_cache::Sanitized {
            html: sanitized.html.clone(),
            blocked_remote_images: sanitized.blocked_remote_images,
            truncated: sanitized.truncated,
        },
    );
    Ok(MessageBody {
        message_id: id.clone(),
        html: Some(sanitized.html),
        text: stored.text,
        blocked_remote_images: sanitized.blocked_remote_images,
        remote_images_loaded: allow_remote,
        truncated: stored.truncated || sanitized.truncated,
        notice: None,
    })
}

/// The original source of a message, for download (never displayed).
pub(crate) async fn message_source(shared: &Shared, id: &MessageId) -> Result<Bytes> {
    let cancel = root(shared);
    load_raw(shared, id, &cancel).await
}

pub(crate) async fn raw_headers(shared: &Arc<Shared>, id: &MessageId) -> Result<RawHeaders> {
    let m = id.clone();
    let stored = shared
        .store
        .read(move |rx| rx.messages().body(&m, None))
        .await?;
    if let Some(h) = stored.and_then(|b| b.raw_headers) {
        return Ok(RawHeaders {
            message_id: id.clone(),
            headers: h,
        });
    }
    // Reading headers must never retry a full body parse, in particular
    // after a prefetch overrun. Scan only the bounded header prefix and
    // stop at the first blank line, even if the body uses other line endings.
    let cancel = root(shared);
    let raw = load_raw(shared, id, &cancel).await?;
    let lim = limits(shared);
    let headers = tokio::task::spawn_blocking(move || {
        let prefix = &raw[..raw.len().min(lim.max_header_bytes)];
        let mut end = 0;
        for line in prefix.split_inclusive(|&b| b == b'\n') {
            if line == b"\r\n" || line == b"\n" {
                break;
            }
            end += line.len();
        }
        String::from_utf8_lossy(&prefix[..end])
            .trim_end_matches(['\r', '\n'])
            .replace('\0', "\u{fffd}")
    })
    .await
    .map_err(|_| error::internal("Reading headers failed."))?;
    Ok(RawHeaders {
        message_id: id.clone(),
        headers,
    })
}

/// The raw source: sealed copy, else fetched and sealed now.
async fn load_raw(shared: &Shared, id: &MessageId, cancel: &CancellationToken) -> Result<Bytes> {
    let loc = locate(shared, id).await?;
    if let Some(b) = &loc.raw_blob {
        return Ok(Bytes::from(
            shared
                .store
                .read_blob(b, shared.options.max_message_bytes)
                .await?,
        ));
    }
    if loc.size > shared.options.max_message_bytes {
        return Err(crate::api::EngineError::new(
            offtray_contracts::ApiErrorCode::PayloadTooLarge,
            "The message is too large.",
        ));
    }
    let raw = fetch_raw(shared, &loc.account, &loc.key, cancel)
        .await
        .map_err(|e| error::provider_error(&e))?;
    if raw.len() as u64 > shared.options.max_message_bytes {
        return Err(crate::api::EngineError::new(
            offtray_contracts::ApiErrorCode::PayloadTooLarge,
            "The message is too large.",
        ));
    }
    let sealed = shared
        .store
        .seal_blob(
            Some(loc.account.clone()),
            BlobKind::RawMessage,
            raw.to_vec(),
        )
        .await?;
    store_raw_only(shared, id, Some(sealed)).await?;
    Ok(raw)
}

pub(crate) async fn open_attachment(
    shared: &Arc<Shared>,
    message: &MessageId,
    attachment: &AttachmentId,
) -> Result<AttachmentContent> {
    let (m, a) = (message.clone(), attachment.clone());
    let stored = shared
        .store
        .read(move |rx| rx.messages().attachment(&m, &a, None))
        .await?
        .ok_or_else(|| error::not_found("Attachment"))?;
    if stored.meta.size_bytes > shared.options.max_message_bytes {
        return Err(crate::api::EngineError::new(
            offtray_contracts::ApiErrorCode::PayloadTooLarge,
            "The attachment is too large.",
        ));
    }
    let content: Vec<u8> = if let Some(b) = &stored.blob_id {
        shared
            .store
            .read_blob(b, shared.options.max_message_bytes)
            .await?
    } else {
        let cancel = root(shared);
        let raw = load_raw(shared, message, &cancel).await?;
        let lim = limits(shared);
        let part = stored.part_ref.clone();
        tokio::task::spawn_blocking(move || {
            parse_message(&raw, &lim).ok().and_then(|p| {
                p.attachments
                    .into_iter()
                    .find(|x| x.part_ref == part)
                    .map(|x| x.content.into_owned())
            })
        })
        .await
        .map_err(|_| error::internal("Reading the attachment failed."))?
        .ok_or_else(|| error::not_found("Attachment"))?
    };
    // Re-validated at the boundary: safe name, normalized type, preview only
    // when the declared type and the bytes agree.
    let filename = sanitize_filename(Some(&stored.meta.filename));
    let mime_type = normalize_mime_type(&stored.meta.mime_type)
        .unwrap_or_else(|| "application/octet-stream".to_owned());
    let preview = classify_attachment(&mime_type, &content);
    Ok(AttachmentContent {
        meta: AttachmentMeta {
            id: stored.meta.id,
            message_id: stored.meta.message_id,
            filename,
            mime_type,
            size_bytes: content.len() as u64,
            inline: stored.meta.inline,
            preview,
        },
        content: Bytes::from(content),
    })
}

/// Parsed source of a message, for reply prefill (sealed copy or fetched).
pub(crate) async fn raw_for_reply(shared: &Shared, id: &MessageId) -> Result<Bytes> {
    let cancel = root(shared);
    load_raw(shared, id, &cancel).await
}

/* =============================================================== prefetch */

/// Background prefetch: recent, not too large bodies, bounded concurrency,
/// per-account backoff. Sleeps until woken by new mail (no polling).
pub(crate) async fn prefetch_worker(shared: Arc<Shared>, root: CancellationToken) {
    let mut backoff: HashMap<AccountId, (u32, Instant)> = HashMap::new();
    loop {
        let next_retry = backoff.values().map(|(_, at)| *at).min();
        let timer = async {
            match next_retry {
                Some(at) => shared.sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            () = root.cancelled() => return,
            () = shared.wake_prefetch.notified() => {}
            () = timer => {}
        }
        for rt in shared.runtimes() {
            if root.is_cancelled() {
                return;
            }
            if rt.is_paused() {
                continue;
            }
            if let Some((_, at)) = backoff.get(&rt.id)
                && *at > shared.now()
            {
                continue;
            }
            match prefetch_account(&shared, &rt.id, &root).await {
                Ok(()) => {
                    backoff.remove(&rt.id);
                }
                Err(e) if e.is_cancelled() => return,
                Err(e) if e.category == ErrorCategory::Auth => {
                    // No timer for broken credentials: the next sync that
                    // brings mail (after they are fixed) wakes the prefetch.
                    backoff.remove(&rt.id);
                }
                Err(e) => {
                    let n = backoff.get(&rt.id).map_or(0, |(n, _)| *n);
                    let delay = std::time::Duration::from_mins(1)
                        .saturating_mul(1u32 << n.min(6))
                        .max(e.retry_after.unwrap_or_default());
                    tracing::info!(
                        event = "prefetch_backoff",
                        account = %rt.alias,
                        category = e.category.as_str()
                    );
                    backoff.insert(rt.id.clone(), (n + 1, after(shared.now(), delay)));
                }
            }
        }
        backoff.retain(|a, _| shared.runtime(a).is_some());
    }
}

async fn prefetch_account(
    shared: &Arc<Shared>,
    account: &AccountId,
    root: &CancellationToken,
) -> std::result::Result<(), ProviderError> {
    let mut done = 0u64;
    loop {
        let since = shared
            .now()
            .checked_sub(shared.options.prefetch_window)
            .unwrap_or(Instant::MIN);
        let a = account.clone();
        let max = shared.options.prefetch_max_bytes;
        let batch = shared
            .store
            .read(move |rx| rx.messages().pending_bodies(&a, since, max, PREFETCH_BATCH))
            .await
            .map_err(|_| ProviderError::transient("The local store failed."))?;
        if batch.is_empty() {
            break;
        }
        let mut set: JoinSet<(MessageId, std::result::Result<Option<Prepared>, BodyError>)> =
            JoinSet::new();
        for (id, _) in batch {
            let permit = tokio::select! {
                () = root.cancelled() => return Err(ProviderError::cancelled()),
                p = Arc::clone(&shared.prefetch_slots).acquire_owned() => {
                    p.map_err(|_| ProviderError::cancelled())?
                }
            };
            let s = Arc::clone(shared);
            let cancel = root.child_token();
            set.spawn(async move {
                // Released when the task ends, even when it is aborted.
                let _permit = permit;
                let r = prepare(&s, &id, &cancel).await;
                (id, r)
            });
        }
        let mut failure: Option<ProviderError> = None;
        let mut ready: Vec<Prepared> = Vec::new();
        let mut gave_up: Vec<MessageId> = Vec::new();
        while let Some(joined) = set.join_next().await {
            let Ok((id, r)) = joined else { continue };
            match r {
                Ok(Some(p)) => ready.push(p),
                Ok(None) => done += 1,
                Err(BodyError::Provider(e)) => {
                    if matches!(
                        e.category,
                        ErrorCategory::NotFound | ErrorCategory::Permanent
                    ) && !e.is_cancelled()
                    {
                        // Gone or unfetchable: stop retrying this one.
                        gave_up.push(id);
                    } else if failure.is_none() {
                        failure = Some(e);
                    }
                }
                Err(BodyError::Engine(_)) => gave_up.push(id),
            }
        }
        // One transaction for the whole batch.
        done += ready.len() as u64;
        if !ready.is_empty() || !gave_up.is_empty() {
            let r = shared
                .store
                .transaction(move |tx| {
                    for p in &ready {
                        write_parsed(tx, p, None)?;
                    }
                    for id in &gave_up {
                        tx.messages().update_derived(
                            id,
                            &DerivedPatch {
                                body_state: Some(BodyState::Error),
                                ..DerivedPatch::default()
                            },
                            None,
                        )?;
                    }
                    Ok::<_, StorageError>(())
                })
                .await;
            if r.is_err() {
                return Err(ProviderError::transient("The local store failed."));
            }
        }
        if let Some(e) = failure {
            return Err(e);
        }
        if root.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
    }
    if done > 0 {
        tracing::debug!(event = "prefetch_done", count = done);
        shared
            .events
            .changed(ChangeScope::Conversations, Some(account), &Affected::all());
    }
    Ok(())
}
