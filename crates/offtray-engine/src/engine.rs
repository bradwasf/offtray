//! The [`MailEngine`] implementation: lifecycle, and the thin entry points
//! that delegate to the modules.

use std::fmt;
use std::sync::{Arc, PoisonError};

use async_trait::async_trait;
use offtray_contracts::api::{
    AccountStatus, AccountTestResult, ActionRequest, ActionResult, CreateAccountRequest,
    CreateDraftRequest, ImapSmtpSettings, OAuthAuthorization, OAuthCallbackQuery, OAuthProvider,
    OAuthStatus, ProviderCatalog, RawHeaders, ReauthorizeAccountRequest, RecipientSuggestQuery,
    SearchFilterEntry, SearchInterpretation, SearchPage, SearchQuery, SendDraftRequest,
    StartOAuthRequest, UpdateAccountRequest, UpdateDraftRequest,
};
use offtray_contracts::capabilities::ProviderKind;
use offtray_contracts::domain::{Account, Draft, EmailAddress, MessageBody, OutboxItem};
use offtray_contracts::events::ServerEvent;
use offtray_contracts::provider::{CancellationToken, OAuthBeginRequest};
use offtray_contracts::{
    AccountId, AttachmentId, DraftId, MessageId, OperationId, OutboxId, Validate,
};
use offtray_storage::StorageError;
use tokio::sync::broadcast;

use crate::EngineDeps;
use crate::api::{AttachmentContent, DraftAttachmentUpload, EngineError, EngineStatus, MailEngine};
use crate::error::{self, Result};
use crate::runtime::AccountRuntime;
use crate::shared::{Lifecycle, Shared, with_timeout};

pub(crate) struct Engine {
    shared: Arc<Shared>,
}

impl fmt::Debug for Engine {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Engine")
            .field("started", &self.shared.is_started())
            .finish_non_exhaustive()
    }
}

impl Engine {
    pub(crate) fn new(deps: EngineDeps) -> Self {
        Self {
            shared: Arc::new(Shared::new(deps)),
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        // Tasks of an engine dropped without `stop` end at their next await.
        if let Some(root) = self.shared.root_token() {
            root.cancel();
        }
    }
}

#[async_trait]
impl MailEngine for Engine {
    async fn start(&self) -> Result<(), EngineError> {
        let shared = &self.shared;
        let _admin = shared.admin.lock().await;
        if shared.is_started() {
            return Ok(());
        }
        // Recovery: nothing can be in flight or sending at startup.
        let requeued = shared
            .store
            .transaction(|tx| tx.mutations().recover_in_flight())
            .await?;
        let interrupted = crate::outbox::recover(shared).await?;
        if requeued > 0 || !interrupted.is_empty() {
            tracing::info!(
                event = "startup_recovery",
                mutations_requeued = requeued,
                sends_unknown = interrupted.len()
            );
        }
        for item in interrupted {
            shared.events.outbox(item);
        }
        let root = CancellationToken::new();
        {
            let mut life = shared
                .lifecycle
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            *life = Lifecycle {
                started: true,
                root: Some(root.clone()),
                tasks: Vec::new(),
            };
        }
        let tasks = vec![
            tokio::spawn(crate::schedulers::event_flusher(
                Arc::clone(shared),
                root.clone(),
            )),
            tokio::spawn(crate::schedulers::snooze_waker(
                Arc::clone(shared),
                root.clone(),
            )),
            tokio::spawn(crate::outbox::send_scheduler(
                Arc::clone(shared),
                root.clone(),
            )),
            tokio::spawn(crate::bodies::prefetch_worker(
                Arc::clone(shared),
                root.clone(),
            )),
        ];
        let records = shared.store.read(|rx| rx.accounts().list()).await?;
        for record in records {
            let Some(factory) = shared.factory(record.provider) else {
                tracing::warn!(
                    event = "provider_unavailable",
                    provider = record.provider.as_str()
                );
                continue;
            };
            let rt = AccountRuntime::new(record.id.clone(), factory, record.paused, &root);
            crate::accounts::start_runtime(shared, &rt);
        }
        shared
            .lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .tasks
            .extend(tasks);
        shared.wake_prefetch.notify_one();
        tracing::info!(event = "engine_started", accounts = shared.runtimes().len());
        Ok(())
    }

    async fn stop(&self) {
        let shared = &self.shared;
        let _admin = shared.admin.lock().await;
        let life = std::mem::take(
            &mut *shared
                .lifecycle
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
        );
        if !life.started {
            return;
        }
        if let Some(root) = &life.root {
            root.cancel();
        }
        for rt in shared.take_all_runtimes() {
            rt.shutdown(shared).await;
        }
        for t in life.tasks {
            if let Err(e) = t.await
                && e.is_panic()
            {
                tracing::error!(event = "engine_task_panicked");
            }
        }
        shared.events.flush();
        tracing::info!(event = "engine_stopped");
    }

    fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.shared.events.subscribe()
    }

    fn provider_catalog(&self) -> ProviderCatalog {
        crate::accounts::provider_catalog(&self.shared)
    }

    async fn list_accounts(&self) -> Result<Vec<Account>, EngineError> {
        crate::accounts::list_accounts(&self.shared).await
    }

    async fn create_account(&self, request: CreateAccountRequest) -> Result<Account, EngineError> {
        crate::accounts::create_account(&self.shared, request).await
    }

    async fn update_account(
        &self,
        account: &AccountId,
        patch: UpdateAccountRequest,
    ) -> Result<Account, EngineError> {
        crate::accounts::update_account(&self.shared, account, patch).await
    }

    async fn remove_account(&self, account: &AccountId) -> Result<(), EngineError> {
        crate::accounts::remove_account(&self.shared, account).await
    }

    async fn reauthorize_account(
        &self,
        account: &AccountId,
        request: ReauthorizeAccountRequest,
    ) -> Result<Account, EngineError> {
        crate::accounts::reauthorize_account(&self.shared, account, request).await
    }

    async fn request_sync(&self, account: &AccountId) -> Result<(), EngineError> {
        crate::accounts::request_sync(&self.shared, account).await
    }

    async fn test_imap_smtp(
        &self,
        settings: ImapSmtpSettings,
    ) -> Result<AccountTestResult, EngineError> {
        crate::accounts::test_imap_smtp(&self.shared, settings).await
    }

    async fn start_oauth(
        &self,
        request: StartOAuthRequest,
        redirect_uri: String,
    ) -> Result<OAuthAuthorization, EngineError> {
        request.validate().map_err(|e| error::validation(&e))?;
        let kind = match request.provider {
            OAuthProvider::Gmail => ProviderKind::Gmail,
            OAuthProvider::MicrosoftGraph => ProviderKind::MicrosoftGraph,
        };
        let factory = self
            .shared
            .factory(kind)
            .ok_or_else(|| error::unsupported("This provider is not available."))?;
        let flow = factory
            .oauth()
            .ok_or_else(|| error::unsupported("This provider does not use OAuth."))?;
        let begin = flow
            .begin(&OAuthBeginRequest {
                client_id: request.client_id.clone(),
                client_secret: request.client_secret.clone(),
                redirect_uri: redirect_uri.clone(),
                // Only Microsoft has tenants; any other provider ignores one.
                tenant: match kind {
                    ProviderKind::MicrosoftGraph => request.tenant.clone().map(String::from),
                    _ => None,
                },
            })
            .map_err(|e| error::provider_error(&e))?;
        let id = offtray_security::tokens::random_id()
            .map_err(|_| error::internal("The random number generator failed."))?;
        tracing::info!(event = "oauth_started", provider = kind.as_str());
        Ok(self.shared.oauth.insert(
            id,
            begin.state,
            kind,
            begin.pending,
            redirect_uri,
            begin.authorization_url,
            self.shared.now(),
        ))
    }

    async fn oauth_authorization(
        &self,
        authorization_id: &str,
    ) -> Result<OAuthAuthorization, EngineError> {
        self.shared
            .oauth
            .get(authorization_id, self.shared.now())
            .ok_or_else(|| error::not_found("Authorization"))
    }

    async fn complete_oauth(&self, query: OAuthCallbackQuery) -> bool {
        let shared = &self.shared;
        if query.validate().is_err() {
            return false;
        }
        let Some(state) = query.state.as_deref() else {
            return false;
        };
        let Some(flow) = shared.oauth.claim_state(state, shared.now()) else {
            tracing::info!(event = "oauth_callback_rejected");
            return false;
        };
        if let Some(err) = query.error.as_deref() {
            let status = if err == "access_denied" {
                OAuthStatus::Denied
            } else {
                OAuthStatus::Failed
            };
            shared.oauth.finish(
                &flow.authorization_id,
                status,
                None,
                None,
                Some(callback_error_message(err).to_owned()),
            );
            return false;
        }
        let Some(code) = query.code.clone() else {
            shared.oauth.finish(
                &flow.authorization_id,
                OAuthStatus::Failed,
                None,
                None,
                Some("The provider sent no authorization code.".to_owned()),
            );
            return false;
        };
        let Some(factory) = shared.factory(flow.kind) else {
            return false;
        };
        let cancel = shared
            .root_token()
            .map_or_else(CancellationToken::new, |t| t.child_token());
        let pending = flow.pending.clone();
        let result = with_timeout(shared, &cancel, |t| async move {
            match factory.oauth() {
                Some(f) => f.complete(&pending, &code, &t).await,
                None => Err(offtray_contracts::provider::ProviderError::unsupported(
                    "This provider does not use OAuth.",
                )),
            }
        })
        .await;
        match result {
            Ok(done) => {
                shared.oauth.finish(
                    &flow.authorization_id,
                    OAuthStatus::Complete,
                    Some(done.authorization),
                    Some(done.email_address),
                    None,
                );
                tracing::info!(event = "oauth_completed");
                true
            }
            Err(e) => {
                tracing::info!(event = "oauth_failed", category = e.category.as_str());
                shared.oauth.finish(
                    &flow.authorization_id,
                    OAuthStatus::Failed,
                    None,
                    None,
                    Some(error::redact(&e.message)),
                );
                false
            }
        }
    }

    async fn message_body(
        &self,
        message: &MessageId,
        remote_images: bool,
    ) -> Result<MessageBody, EngineError> {
        crate::bodies::message_body(&self.shared, message, remote_images).await
    }
    async fn message_source(&self, message: &MessageId) -> Result<bytes::Bytes, EngineError> {
        crate::bodies::message_source(&self.shared, message).await
    }

    async fn raw_headers(&self, message: &MessageId) -> Result<RawHeaders, EngineError> {
        crate::bodies::raw_headers(&self.shared, message).await
    }

    async fn open_attachment(
        &self,
        message: &MessageId,
        attachment: &AttachmentId,
    ) -> Result<AttachmentContent, EngineError> {
        crate::bodies::open_attachment(&self.shared, message, attachment).await
    }

    async fn search(&self, query: SearchQuery) -> Result<SearchPage, EngineError> {
        query.validate().map_err(|e| error::validation(&e))?;
        let prefs = self.shared.preferences().await?;
        let parsed = offtray_mail::search::parse_search_query(&query.q, &prefs.timezone);
        let filter = parsed.filter.clone();
        let account = query.account_id.clone();
        let cursor = query.cursor.clone();
        let limit = query.limit;
        let (page, coverage) = self
            .shared
            .store
            .read(move |rx| {
                let page = rx
                    .search()
                    .search(&filter, account.as_ref(), cursor.as_ref(), limit)?;
                let coverage = rx.search().coverage(account.as_ref())?;
                Ok::<_, StorageError>((page, coverage))
            })
            .await
            .map_err(|e| match e {
                StorageError::InvalidCursor => error::invalid("The cursor is invalid."),
                other => other.into(),
            })?;
        Ok(SearchPage {
            items: page.items,
            next_cursor: page.next_cursor,
            interpreted: SearchInterpretation {
                text: parsed.interpreted.text,
                filters: parsed
                    .interpreted
                    .filters
                    .into_iter()
                    .map(|f| SearchFilterEntry {
                        key: f.key,
                        value: f.value,
                    })
                    .collect(),
                warnings: parsed.warnings,
            },
            coverage: coverage.into(),
        })
    }

    async fn suggest_recipients(
        &self,
        query: RecipientSuggestQuery,
    ) -> Result<Vec<EmailAddress>, EngineError> {
        query.validate().map_err(|e| error::validation(&e))?;
        Ok(self
            .shared
            .store
            .read(move |rx| {
                rx.correspondents()
                    .suggest(&query.q, query.account_id.as_ref(), query.limit)
            })
            .await?)
    }

    async fn unread_inbox_count(&self) -> Result<u64, EngineError> {
        self.shared.unread_inbox_count().await
    }

    async fn status(&self) -> Result<EngineStatus, EngineError> {
        let (accounts, outbox_pending) = self
            .shared
            .store
            .read(|rx| {
                let mut out = Vec::new();
                for r in rx.accounts().list()? {
                    let state = rx.sync().state(&r.id)?;
                    out.push(AccountStatus {
                        account_id: r.id,
                        phase: serde_json::to_value(state.phase)
                            .ok()
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .unwrap_or_default(),
                        pending_mutations: i64::try_from(state.pending_mutations)
                            .unwrap_or(i64::MAX),
                    });
                }
                Ok::<_, StorageError>((out, rx.outbox().pending_count()?))
            })
            .await?;
        Ok(EngineStatus {
            accounts,
            outbox_pending,
        })
    }

    async fn perform_action(&self, request: ActionRequest) -> Result<ActionResult, EngineError> {
        crate::actions::perform_action(&self.shared, request).await
    }

    async fn undo_action(&self, operation: &OperationId) -> Result<ActionResult, EngineError> {
        crate::actions::undo_action(&self.shared, operation).await
    }

    async fn create_draft(&self, request: CreateDraftRequest) -> Result<Draft, EngineError> {
        crate::compose::create_draft(&self.shared, request).await
    }

    async fn update_draft(
        &self,
        draft: &DraftId,
        request: UpdateDraftRequest,
    ) -> Result<Draft, EngineError> {
        crate::compose::update_draft(&self.shared, draft, request).await
    }

    async fn delete_draft(&self, draft: &DraftId) -> Result<(), EngineError> {
        crate::compose::delete_draft(&self.shared, draft).await
    }

    async fn add_draft_attachment(
        &self,
        draft: &DraftId,
        upload: DraftAttachmentUpload,
    ) -> Result<Draft, EngineError> {
        crate::compose::add_draft_attachment(&self.shared, draft, upload).await
    }

    async fn remove_draft_attachment(
        &self,
        draft: &DraftId,
        attachment: &AttachmentId,
    ) -> Result<Draft, EngineError> {
        crate::compose::remove_draft_attachment(&self.shared, draft, attachment).await
    }

    async fn send_draft(
        &self,
        draft: &DraftId,
        request: SendDraftRequest,
    ) -> Result<OutboxItem, EngineError> {
        crate::outbox::send_draft(&self.shared, draft, request).await
    }

    async fn list_outbox(&self) -> Result<Vec<OutboxItem>, EngineError> {
        crate::outbox::list_outbox(&self.shared).await
    }

    async fn cancel_outbox_item(&self, outbox: &OutboxId) -> Result<OutboxItem, EngineError> {
        crate::outbox::cancel_outbox_item(&self.shared, outbox).await
    }

    async fn resolve_outbox_item(
        &self,
        outbox: &OutboxId,
        action: offtray_contracts::domain::OutboxAction,
    ) -> Result<OutboxItem, EngineError> {
        crate::outbox::resolve_outbox_item(&self.shared, outbox, action).await
    }
}

/// A user-facing message for an OAuth error returned to the redirect URI
/// (RFC 6749 section 4.1.2.1 and the `OpenID` Connect prompt errors). The
/// provider's free-text `error_description` is never shown or logged.
fn callback_error_message(error: &str) -> &'static str {
    match error {
        "consent_required" | "interaction_required" | "login_required" => {
            "The sign-in needs approval that was not given. Your organization may require an administrator to approve the app first."
        }
        "invalid_request"
        | "unauthorized_client"
        | "unsupported_response_type"
        | "invalid_scope"
        | "invalid_client" => {
            "The provider refused the app registration. Check the client ID, the tenant and the redirect URI."
        }
        "server_error" | "temporarily_unavailable" => {
            "The provider could not complete the sign-in. Try again in a few minutes."
        }
        _ => "The provider did not grant access.",
    }
}
