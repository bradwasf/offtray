//! The optional local AI routes (`/ai/...`). See `offtray-ai` and
//! `docs/features/local-ai.md`.
//!
//! These handlers only **read**: the conversation, its message bodies (the
//! same sanitized bodies the reader shows) and the account's labels. They
//! hand plain text to `AiService` and return its validated suggestion. They
//! never call a mutating engine method; applying a suggestion is a separate,
//! ordinary request the owner makes with an explicit click. While AI is off
//! no mail is read and no request is made.

use std::time::Duration;

use offtray_ai::{
    AiError, AiService, ConversationInput, EndpointError, FolderChoice, LabelChoice, MailMessage,
    TaskInput, body_text, sanitized_body_text,
};
use offtray_contracts::ai::{AiModelList, AiSettings, AiTask, AiTaskPath, AiTaskRequest};
use offtray_contracts::domain::{ConversationDetail, EmailAddress};
use offtray_contracts::events::{ChangeScope, ServerEvent};
use offtray_contracts::{ApiErrorCode, MessageId};

use super::dispatch::Ctx;
use super::error::ApiFailure;
use super::handlers::{HandlerResult, ok};
use super::{no_content, request};

/// Most recent messages read for one task (the prompt keeps at most this many).
const MAX_MESSAGES: usize = 8;
/// Characters of text taken from one message body.
const MAX_BODY_CHARS: usize = 4_000;
/// Time allowed to load one message body.
const BODY_TIMEOUT: Duration = Duration::from_secs(15);

const fn endpoint_message(e: EndpointError) -> &'static str {
    match e {
        EndpointError::Scheme => {
            "use http:// followed by a loopback address and a port, e.g. http://127.0.0.1:11434"
        }
        EndpointError::Extra => "may not contain credentials, a path, a query or a fragment",
        EndpointError::NotLoopback => {
            "must be on this machine: 127.0.0.1 (or another 127.x.y.z), [::1] or localhost"
        }
        EndpointError::MissingPort => "must include the port, e.g. :11434",
        EndpointError::BadPort => "the port must be a number from 1 to 65535",
        EndpointError::Length => "is empty or too long",
    }
}

/// Maps a service failure onto the API. Messages are fixed texts: never
/// mail, prompts or model output.
fn failure(e: &AiError) -> ApiFailure {
    match e {
        AiError::Disabled
        | AiError::NoModel
        | AiError::InvalidModel
        | AiError::Endpoint(_)
        | AiError::Duplicate
        | AiError::Cancelled => ApiFailure::new(ApiErrorCode::Conflict, e.to_string()),
        AiError::Busy => {
            let mut f = ApiFailure::rate_limited(5);
            f.message = e.to_string().into();
            f
        }
        AiError::Unreachable
        | AiError::NotLoopback
        | AiError::Timeout
        | AiError::ModelMissing
        | AiError::Redirect
        | AiError::Upstream(_)
        | AiError::TooLarge
        | AiError::InvalidOutput(_) => ApiFailure::new(ApiErrorCode::Unavailable, e.to_string()),
    }
}

async fn settings(ctx: &Ctx) -> Result<AiSettings, ApiFailure> {
    Ok(ctx.state.store.read(|rx| rx.ai_settings().get()).await?)
}

pub async fn get_ai_settings(ctx: &Ctx) -> HandlerResult {
    ok(&settings(ctx).await?)
}

pub async fn update_ai_settings(ctx: &Ctx) -> HandlerResult {
    let body: AiSettings = request::json(&ctx.body)?;
    let checked = AiService::check_settings(&body).map_err(|e| match e {
        AiError::Endpoint(e) => ApiFailure::invalid("endpoint", endpoint_message(e)),
        _ => ApiFailure::invalid("model", "is not a valid model name"),
    })?;
    // Pointing AI at another endpoint, or turning it on, decides where mail
    // content is sent: like host configuration, that needs a recent
    // sign-in (security review I-14). Changing the model or turning AI off
    // does not.
    let fresh = ctx.state.auth.is_fresh(&ctx.session()?.record);
    let stored = checked.clone();
    let written = ctx
        .state
        .store
        .transaction(move |tx| {
            let current = tx.ai_settings().get()?;
            let sensitive =
                current.endpoint != stored.endpoint || (stored.enabled && !current.enabled);
            if sensitive && !fresh {
                return Ok(false);
            }
            tx.ai_settings().set(&stored)?;
            Ok::<_, offtray_storage::StorageError>(true)
        })
        .await?;
    if !written {
        return Err(super::handlers::needs_recent_sign_in());
    }
    tracing::info!(target: "offtray_server::ai", enabled = checked.enabled, "ai settings changed");
    let _ = ctx.state.server_events.send(ServerEvent::Changed {
        scope: ChangeScope::Preferences,
        account_id: None,
        conversation_ids: None,
    });
    ok(&checked)
}

pub async fn list_ai_models(ctx: &Ctx) -> HandlerResult {
    let s = settings(ctx).await?;
    let items = ctx
        .state
        .ai
        .list_models(&s, &ctx.state.shutdown)
        .await
        .map_err(|e| failure(&e))?;
    ok(&AiModelList { items })
}

pub fn cancel_ai_task(ctx: &Ctx) -> HandlerResult {
    let path: AiTaskPath = request::path(&ctx.params)?;
    ctx.state.ai.cancel(path.task_id.as_str());
    Ok(no_content())
}

fn address(a: Option<&EmailAddress>) -> String {
    match a {
        Some(EmailAddress {
            name: Some(n),
            address,
        }) if !n.trim().is_empty() => format!("{n} <{address}>"),
        Some(a) => a.address.clone(),
        None => "(unknown sender)".to_owned(),
    }
}

/// The conversation as plain text, newest `MAX_MESSAGES` non-draft messages.
async fn conversation_text(ctx: &Ctx, detail: &ConversationDetail) -> ConversationInput {
    let messages: Vec<_> = detail.messages.iter().filter(|m| !m.is_draft).collect();
    let start = messages.len().saturating_sub(MAX_MESSAGES);
    let mut out = Vec::with_capacity(messages.len() - start);
    for m in &messages[start..] {
        let id: MessageId = m.id.clone();
        let body =
            match tokio::time::timeout(BODY_TIMEOUT, ctx.state.engine.message_body(&id, false))
                .await
            {
                // The engine serves the sanitizer's output: its quote
                // markers are the only signal left to skip quoted history by.
                Ok(Ok(b)) => {
                    sanitized_body_text(b.text.as_deref(), b.html.as_deref(), MAX_BODY_CHARS)
                }
                // A body that cannot be loaded right now: use its preview.
                _ => body_text(Some(&m.snippet), None, MAX_BODY_CHARS),
            };
        out.push(MailMessage {
            from: address(m.from.as_ref()),
            date: Some(m.sent_at.unwrap_or(m.received_at).to_string()),
            subject: m.subject.clone(),
            body,
        });
    }
    ConversationInput {
        subject: detail.conversation.subject.clone(),
        messages: out,
        earlier_omitted: start,
    }
}

pub async fn run_ai_task(ctx: &Ctx) -> HandlerResult {
    let req: AiTaskRequest = request::json(&ctx.body)?;
    let s = settings(ctx).await?;
    // While off, nothing is read and nothing is sent.
    if !s.enabled {
        return Err(failure(&AiError::Disabled));
    }
    if s.model.is_none() {
        return Err(failure(&AiError::NoModel));
    }
    let id = req.conversation_id.clone();
    let detail = ctx
        .state
        .store
        .read(move |rx| rx.conversations().detail(&id, None))
        .await?
        .ok_or_else(ApiFailure::not_found)?;
    let (labels, applied) = if req.task == AiTask::SuggestLabels {
        let account = detail.conversation.account_id.clone();
        let mailboxes = ctx
            .state
            .store
            .read(move |rx| rx.mailboxes().list(Some(&account)))
            .await?;
        let labels = mailboxes
            .into_iter()
            .filter(|m| m.role.is_none() && m.selectable)
            .map(|m| LabelChoice {
                mailbox_id: m.id,
                name: m.path.join(" / "),
            })
            .collect();
        (labels, detail.conversation.mailbox_ids.clone())
    } else {
        (Vec::new(), Vec::new())
    };
    // suggest_folder chooses among the app-only folders (ADR 0025); the
    // result is only a suggestion the owner applies with `set_folder`.
    let folders = if req.task == AiTask::SuggestFolder {
        ctx.state
            .store
            .read(|rx| rx.folders().list())
            .await?
            .into_iter()
            .map(|f| FolderChoice {
                folder_id: f.id,
                name: f.name.0,
            })
            .collect()
    } else {
        Vec::new()
    };
    let current_folder = detail.conversation.folder_id.clone();
    let conversation = conversation_text(ctx, &detail).await;
    let result = ctx
        .state
        .ai
        .run(
            &s,
            req.task_id.as_str(),
            TaskInput {
                task: req.task,
                conversation,
                labels,
                applied,
                folders,
                current_folder,
            },
            &ctx.state.shutdown,
        )
        .await
        .map_err(|e| failure(&e))?;
    ok(&result)
}
