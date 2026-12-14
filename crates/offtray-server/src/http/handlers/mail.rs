//! Status, preferences, accounts, OAuth, reading, triage and composing.
//!
//! Plain reads go straight to storage with ownership scoping on every id (a
//! well-formed id that is absent, or that belongs to another account than
//! the one the request names, is `not_found`); everything else goes
//! through the `MailEngine`.

use axum::body::Body;
use axum::response::Response;
use http::{HeaderValue, header};
use offtray_contracts::api::{
    AccountFilterQuery, AccountPath, ActionRequest, ConversationListQuery, ConversationPath,
    CreateAccountRequest, CreateDraftRequest, DraftAttachmentPath, DraftPath, ImapSmtpSettings,
    ItemList, MessageBodyQuery, MessagePath, OAuthAuthorizationPath, OAuthCallbackQuery,
    OAuthRedirect, OperationPath, OutboxPath, ReauthorizeAccountRequest, RecipientSuggestQuery,
    SearchQuery, SendDraftRequest, ServerStatus, StartOAuthRequest, UpdateAccountRequest,
    UpdateDraftRequest,
};
use offtray_contracts::domain::PreferencesPatch;
use offtray_contracts::events::{ChangeScope, ServerEvent};
use offtray_contracts::{AccountId, Validate};
use offtray_security::guards::HostMatch;
use offtray_security::redact::SecurityEvent;

use super::{HandlerResult, ok};
use crate::http::dispatch::Ctx;
use crate::http::error::ApiFailure;
use crate::http::headers::CALLBACK_CSP;
use crate::http::{no_content, request};
use crate::meta;

/// `not_found` unless the account exists.
async fn require_account(ctx: &Ctx, account: Option<&AccountId>) -> Result<(), ApiFailure> {
    let Some(account) = account.cloned() else {
        return Ok(());
    };
    let exists = ctx
        .state
        .store
        .read(move |rx| rx.accounts().exists(&account))
        .await?;
    if exists {
        Ok(())
    } else {
        Err(ApiFailure::not_found())
    }
}

/* ---------------------------------------------------------- status, prefs */

pub async fn get_status(ctx: &Ctx) -> HandlerResult {
    let state = &ctx.state;
    let engine = state.engine.status().await?;
    ok(&ServerStatus {
        server_version: meta::SERVER_VERSION.to_owned(),
        api_version: meta::API_VERSION.to_owned(),
        mode: state.mode,
        demo: state.demo,
        started_at: state.started_at,
        storage: state.store.storage_status(),
        accounts: engine.accounts,
        outbox_pending: engine.outbox_pending,
    })
}

pub async fn get_preferences(ctx: &Ctx) -> HandlerResult {
    ok(&ctx.state.store.read(|rx| rx.preferences().get()).await?)
}

pub async fn update_preferences(ctx: &Ctx) -> HandlerResult {
    let patch: PreferencesPatch = request::json(&ctx.body)?;
    let prefs = ctx
        .state
        .store
        .transaction(move |tx| tx.preferences().patch(patch))
        .await?;
    let _ = ctx.state.server_events.send(ServerEvent::Changed {
        scope: ChangeScope::Preferences,
        account_id: None,
        conversation_ids: None,
    });
    ok(&prefs)
}

/* ---------------------------------------------------------------- accounts */

pub async fn list_accounts(ctx: &Ctx) -> HandlerResult {
    ok(&ItemList::new(ctx.state.engine.list_accounts().await?))
}

/// The private-network exception lets the server connect to loopback,
/// private and link-local addresses on any port but 25, so a test or a new
/// account that asks for it could probe the owner's network: it needs a
/// recent sign-in (security review I-4).
fn require_fresh_for_private_network(
    ctx: &Ctx,
    settings: &ImapSmtpSettings,
) -> Result<(), ApiFailure> {
    if !settings.allow_private_network {
        return Ok(());
    }
    let s = ctx.session()?;
    if ctx.state.auth.is_fresh(&s.record) {
        Ok(())
    } else {
        Err(super::needs_recent_sign_in())
    }
}

pub async fn test_account(ctx: &Ctx) -> HandlerResult {
    let settings: ImapSmtpSettings = request::json(&ctx.body)?;
    require_fresh_for_private_network(ctx, &settings)?;
    ok(&ctx.state.engine.test_imap_smtp(settings).await?)
}

pub async fn create_account(ctx: &Ctx) -> HandlerResult {
    let req: CreateAccountRequest = request::json(&ctx.body)?;
    if let CreateAccountRequest::ImapSmtp(imap) = &req {
        require_fresh_for_private_network(ctx, &imap.settings)?;
    }
    let account = ctx.state.engine.create_account(req).await?;
    ctx.state.counts.invalidate();
    ctx.state
        .auth
        .record(SecurityEvent::AccountAdded {
            account_id: account.id.clone(),
        })
        .await;
    ok(&account)
}

pub async fn update_account(ctx: &Ctx) -> HandlerResult {
    let path: AccountPath = request::path(&ctx.params)?;
    let changes: UpdateAccountRequest = request::json(&ctx.body)?;
    ok(&ctx
        .state
        .engine
        .update_account(&path.account_id, changes)
        .await?)
}

pub async fn delete_account(ctx: &Ctx) -> HandlerResult {
    let path: AccountPath = request::path(&ctx.params)?;
    let s = ctx.session()?;
    if !ctx.state.auth.is_fresh(&s.record) {
        return Err(ApiFailure::new(
            offtray_contracts::ApiErrorCode::Forbidden,
            "For your security, sign out and sign in again on this device before removing an account.",
        ));
    }
    ctx.state.engine.remove_account(&path.account_id).await?;
    ctx.state.counts.invalidate();
    ctx.state
        .auth
        .record(SecurityEvent::AccountRemoved {
            account_id: path.account_id,
        })
        .await;
    Ok(no_content())
}

/// New credentials for an existing account, keeping its local data. Like
/// removing an account, a sensitive change: it needs a recent sign-in. The
/// body (a password, or a reference to an OAuth grant) is never logged and
/// the response is the account, which carries no credentials.
pub async fn reauthorize_account(ctx: &Ctx) -> HandlerResult {
    let path: AccountPath = request::path(&ctx.params)?;
    let s = ctx.session()?;
    if !ctx.state.auth.is_fresh(&s.record) {
        return Err(super::needs_recent_sign_in());
    }
    let req: ReauthorizeAccountRequest = request::json(&ctx.body)?;
    let account = ctx
        .state
        .engine
        .reauthorize_account(&path.account_id, req)
        .await?;
    ctx.state.counts.invalidate();
    ctx.state
        .auth
        .record(SecurityEvent::AccountReauthorized {
            account_id: account.id.clone(),
        })
        .await;
    ok(&account)
}

pub async fn sync_account(ctx: &Ctx) -> HandlerResult {
    let path: AccountPath = request::path(&ctx.params)?;
    ctx.state.engine.request_sync(&path.account_id).await?;
    Ok(no_content())
}

pub async fn list_mailboxes(ctx: &Ctx) -> HandlerResult {
    let q: AccountFilterQuery = request::query(&ctx.parts)?;
    require_account(ctx, q.account_id.as_ref()).await?;
    let list = ctx
        .state
        .store
        .read(move |rx| rx.mailboxes().list(q.account_id.as_ref()))
        .await?;
    ok(&ItemList::new(list))
}

/* ------------------------------------------------------------------- OAuth */

/// The exact redirect URI for the origin this request came through.
fn redirect_uri(ctx: &Ctx) -> String {
    let path = format!("{}/oauth/callback", offtray_contracts::API_PREFIX);
    if ctx.host_match == HostMatch::Registered {
        let host = ctx
            .parts
            .headers
            .get(header::HOST)
            .and_then(|v| v.to_str().ok())
            .map(str::to_ascii_lowercase);
        if let Some(host) = host {
            let config = ctx.state.host().config;
            if let Some(o) = config
                .origins()
                .iter()
                .find(|o| o.host_header_values().contains(&host))
            {
                return format!("{}{path}", o.as_str());
            }
        }
    }
    format!("http://127.0.0.1:{}{path}", ctx.state.port)
}

pub fn get_oauth_redirect(ctx: &Ctx) -> HandlerResult {
    ok(&OAuthRedirect {
        redirect_uri: redirect_uri(ctx),
    })
}

pub async fn start_oauth(ctx: &Ctx) -> HandlerResult {
    let req: StartOAuthRequest = request::json(&ctx.body)?;
    ok(&ctx.state.engine.start_oauth(req, redirect_uri(ctx)).await?)
}

pub async fn get_oauth_authorization(ctx: &Ctx) -> HandlerResult {
    let path: OAuthAuthorizationPath = request::path(&ctx.params)?;
    ok(&ctx
        .state
        .engine
        .oauth_authorization(&path.authorization_id)
        .await?)
}

/// `state`, `code` and `error` from the provider's redirect. Providers add
/// other parameters (scope, prompt, ...); those are ignored. A repeated
/// parameter makes the callback fail.
fn callback_query(raw: &str) -> Option<OAuthCallbackQuery> {
    let mut q = OAuthCallbackQuery::default();
    for (k, v) in serde_urlencoded::from_str::<Vec<(String, String)>>(raw).ok()? {
        let slot = match k.as_str() {
            "state" => &mut q.state,
            "code" => &mut q.code,
            "error" => &mut q.error,
            _ => continue,
        };
        if slot.is_some() {
            return None;
        }
        *slot = Some(v);
    }
    q.validate().ok()?;
    Some(q)
}

const CALLBACK_OK: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<meta name=\"referrer\" content=\"no-referrer\"><title>Offtray</title>\
<style>body{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem}</style>\
</head><body><h1>Account connected</h1><p>You can close this tab and return to Offtray.</p></body></html>";

const CALLBACK_FAILED: &str = "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
<meta name=\"referrer\" content=\"no-referrer\"><title>Offtray</title>\
<style>body{font:16px/1.5 system-ui,sans-serif;max-width:32rem;margin:15vh auto;padding:0 1rem}</style>\
</head><body><h1>Authorization did not complete</h1><p>Close this tab and start again from Offtray.</p></body></html>";

/// The provider redirect. Static pages only; nothing from the request is
/// reflected.
pub async fn oauth_callback(ctx: &Ctx) -> HandlerResult {
    let success = match callback_query(ctx.parts.uri.query().unwrap_or("")) {
        Some(q) => ctx.state.engine.complete_oauth(q).await,
        None => false,
    };
    let page = if success {
        CALLBACK_OK
    } else {
        CALLBACK_FAILED
    };
    let mut r = Response::new(Body::from(page));
    r.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    r.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CALLBACK_CSP),
    );
    Ok(r)
}

/* ----------------------------------------------------------------- reading */

pub async fn list_conversations(ctx: &Ctx) -> HandlerResult {
    let q: ConversationListQuery = request::query(&ctx.parts)?;
    require_account(ctx, q.account_id.as_ref()).await?;
    ok(&ctx.state.store.list_conversations(q).await?)
}

pub async fn get_view_counts(ctx: &Ctx) -> HandlerResult {
    let (generation, cached) = ctx.state.counts.get();
    if let Some(counts) = cached {
        return ok(&counts);
    }
    let counts = ctx.state.store.view_counts().await?;
    ctx.state.counts.put(generation, counts.clone());
    ok(&counts)
}

pub async fn get_conversation(ctx: &Ctx) -> HandlerResult {
    let path: ConversationPath = request::path(&ctx.params)?;
    let detail = ctx
        .state
        .store
        .read(move |rx| rx.conversations().detail(&path.conversation_id, None))
        .await?
        .ok_or_else(ApiFailure::not_found)?;
    ok(&detail)
}

pub async fn get_message_body(ctx: &Ctx) -> HandlerResult {
    let path: MessagePath = request::path(&ctx.params)?;
    let q: MessageBodyQuery = request::query(&ctx.parts)?;
    ok(&ctx
        .state
        .engine
        .message_body(&path.message_id, q.remote_images.unwrap_or(false))
        .await?)
}

pub async fn get_message_headers(ctx: &Ctx) -> HandlerResult {
    let path: MessagePath = request::path(&ctx.params)?;
    ok(&ctx.state.engine.raw_headers(&path.message_id).await?)
}

pub async fn search(ctx: &Ctx) -> HandlerResult {
    let q: SearchQuery = request::query(&ctx.parts)?;
    require_account(ctx, q.account_id.as_ref()).await?;
    ok(&ctx.state.engine.search(q).await?)
}

/* ------------------------------------------------------------------ triage */

pub async fn perform_action(ctx: &Ctx) -> HandlerResult {
    let req: ActionRequest = request::json(&ctx.body)?;
    // Bulk actions cost more of the session's action budget.
    let ids = req.conversation_ids.len() + req.message_ids.len();
    if ids > 50
        && let Some(limiter) = ctx
            .state
            .limits
            .expensive
            .get(&crate::state::Expensive::Actions)
    {
        let s = ctx.session()?;
        let cost = u32::try_from(ids / 50).unwrap_or(u32::MAX);
        let d = limiter.take_n(s.record.id.as_str(), cost);
        if !d.allowed {
            return Err(ApiFailure::rate_limited(
                offtray_security::rate_limit::retry_after_secs(&d),
            ));
        }
    }
    let result = ctx.state.engine.perform_action(req).await?;
    ctx.state.counts.invalidate();
    ok(&result)
}

pub async fn undo_action(ctx: &Ctx) -> HandlerResult {
    let path: OperationPath = request::path(&ctx.params)?;
    let result = ctx.state.engine.undo_action(&path.operation_id).await?;
    ctx.state.counts.invalidate();
    ok(&result)
}

/* --------------------------------------------------------------- composing */

pub async fn list_drafts(ctx: &Ctx) -> HandlerResult {
    let q: AccountFilterQuery = request::query(&ctx.parts)?;
    require_account(ctx, q.account_id.as_ref()).await?;
    let list = ctx
        .state
        .store
        .read(move |rx| rx.drafts().list(q.account_id.as_ref()))
        .await?;
    ok(&ItemList::new(list))
}

pub async fn create_draft(ctx: &Ctx) -> HandlerResult {
    let req: CreateDraftRequest = request::json(&ctx.body)?;
    require_account(ctx, Some(&req.account_id)).await?;
    ok(&ctx.state.engine.create_draft(req).await?)
}

pub async fn get_draft(ctx: &Ctx) -> HandlerResult {
    let path: DraftPath = request::path(&ctx.params)?;
    let draft = ctx
        .state
        .store
        .read(move |rx| rx.drafts().get(&path.draft_id, None))
        .await?
        .ok_or_else(ApiFailure::not_found)?;
    ok(&draft)
}

pub async fn update_draft(ctx: &Ctx) -> HandlerResult {
    let path: DraftPath = request::path(&ctx.params)?;
    let req: UpdateDraftRequest = request::json(&ctx.body)?;
    ok(&ctx.state.engine.update_draft(&path.draft_id, req).await?)
}

pub async fn delete_draft(ctx: &Ctx) -> HandlerResult {
    let path: DraftPath = request::path(&ctx.params)?;
    ctx.state.engine.delete_draft(&path.draft_id).await?;
    Ok(no_content())
}

pub async fn remove_draft_attachment(ctx: &Ctx) -> HandlerResult {
    let path: DraftAttachmentPath = request::path(&ctx.params)?;
    ok(&ctx
        .state
        .engine
        .remove_draft_attachment(&path.draft_id, &path.attachment_id)
        .await?)
}

pub async fn suggest_recipients(ctx: &Ctx) -> HandlerResult {
    let q: RecipientSuggestQuery = request::query(&ctx.parts)?;
    require_account(ctx, q.account_id.as_ref()).await?;
    ok(&ItemList::new(
        ctx.state.engine.suggest_recipients(q).await?,
    ))
}

pub async fn send_draft(ctx: &Ctx) -> HandlerResult {
    let path: DraftPath = request::path(&ctx.params)?;
    let req: SendDraftRequest = request::json(&ctx.body)?;
    ok(&ctx.state.engine.send_draft(&path.draft_id, req).await?)
}

pub async fn list_outbox(ctx: &Ctx) -> HandlerResult {
    ok(&ItemList::new(ctx.state.engine.list_outbox().await?))
}

pub async fn cancel_outbox_item(ctx: &Ctx) -> HandlerResult {
    let path: OutboxPath = request::path(&ctx.params)?;
    ok(&ctx.state.engine.cancel_outbox_item(&path.outbox_id).await?)
}

pub async fn resolve_outbox_item(ctx: &Ctx) -> HandlerResult {
    let path: OutboxPath = request::path(&ctx.params)?;
    let req: offtray_contracts::api::ResolveOutboxRequest = request::json(&ctx.body)?;
    ok(&ctx
        .state
        .engine
        .resolve_outbox_item(&path.outbox_id, req.action)
        .await?)
}
