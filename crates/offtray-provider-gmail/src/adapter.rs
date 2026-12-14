//! `GmailAdapter`: the `ProviderAdapter` for one Gmail account.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind, TlsInfo,
};
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, ChangeWait, MutationOutcome, ProviderAdapter, ProviderError,
    ProviderIdentity, ProviderMailbox, ProviderMutation, SaveDraftRequest, SavedDraft, SendOutcome,
    SendRequest, SyncBatch, SyncRequest,
};
use tracing::{debug, info};

use crate::api::{Api, Format};
use crate::config::{GmailConfig, GmailCredentials, RuntimeOptions};
use crate::endpoints::GoogleEndpoints;
use crate::http::HttpClient;
use crate::pacer::Pacer;
use crate::tokens::TokenManager;

/// What the adapter supports, the same for every Gmail account.
pub fn gmail_capabilities() -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: MailboxModel::Labels,
        native_threads: true,
        archive: true,
        trash: true,
        spam: true,
        r#move: true,
        // A labels provider has no folder copies; adding a label is `AddMailbox`.
        copy: false,
        star: true,
        server_drafts: true,
        // Gmail can search, but the adapter contract has no search call yet.
        server_search: false,
        // No Pub/Sub; the engine polls (see README, `wait_for_changes`).
        push: false,
        automatic_sent_copy: true,
        create_mailbox: false,
        send_as: true,
        incremental_sync: IncrementalSync::History,
    }
}

/// Labels as last listed.
#[derive(Debug, Clone, Default)]
pub(crate) struct LabelSnapshot {
    /// Labels reported as mailboxes.
    pub mailboxes: Vec<ProviderMailbox>,
    /// Keys of `mailboxes`.
    pub listed: BTreeSet<String>,
    /// Every label id Gmail returned (including flags and hidden labels).
    pub all: BTreeSet<String>,
}

pub(crate) struct Inner {
    pub(crate) alias: String,
    pub(crate) config: GmailConfig,
    pub(crate) api: Arc<Api>,
    pub(crate) http: Arc<HttpClient>,
    pub(crate) endpoints: Arc<GoogleEndpoints>,
    pub(crate) runtime: RuntimeOptions,
    connected: AtomicBool,
    labels: Mutex<Option<LabelSnapshot>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Inner {
    /// Cancellation first, then the connected state.
    pub(crate) fn ensure(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        if !self.connected.load(Ordering::SeqCst) {
            return Err(ProviderError::not_connected());
        }
        Ok(())
    }

    /// Lists labels and refreshes the cache.
    pub(crate) async fn fetch_labels(
        &self,
        cancel: &CancellationToken,
    ) -> Result<LabelSnapshot, ProviderError> {
        let raw = self.api.labels(cancel).await?;
        let mailboxes = crate::labels::mailboxes(&raw);
        let snapshot = LabelSnapshot {
            listed: crate::labels::keys(&mailboxes),
            all: raw.into_iter().map(|l| l.id).collect(),
            mailboxes,
        };
        *lock(&self.labels) = Some(snapshot.clone());
        Ok(snapshot)
    }

    /// The cached labels, listed when there is no cache or `key` is unknown.
    pub(crate) async fn labels_with(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<LabelSnapshot, ProviderError> {
        if let Some(s) = lock(&self.labels).as_ref()
            && s.all.contains(key)
        {
            return Ok(s.clone());
        }
        self.fetch_labels(cancel).await
    }
}

/// The Gmail adapter of one account.
pub struct GmailAdapter {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for GmailAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GmailAdapter")
            .field("account_alias", &self.inner.alias)
            .finish_non_exhaustive()
    }
}

impl GmailAdapter {
    pub(crate) fn new(
        ctx: &AdapterContext,
        config: GmailConfig,
        credentials: GmailCredentials,
        runtime: RuntimeOptions,
    ) -> Self {
        let endpoints = Arc::new(runtime.endpoints.clone());
        let http = Arc::new(HttpClient::new(
            endpoints.extra_ca_pem.clone(),
            runtime.timeouts.connect,
            runtime.max_idle_connections,
        ));
        let tokens = Arc::new(TokenManager::new(
            Arc::clone(&http),
            Arc::clone(&endpoints),
            Arc::clone(&ctx.clock),
            Arc::clone(&ctx.credential_sink),
            credentials,
            runtime.refresh_margin,
            runtime.timeouts.request,
        ));
        let pacer = Pacer::new(
            runtime.quota,
            runtime.max_concurrency,
            runtime.max_rate_limit_wait,
        );
        let api = Arc::new(Api::new(
            Arc::clone(&http),
            Arc::clone(&endpoints),
            tokens,
            pacer,
            runtime.timeouts,
        ));
        Self {
            inner: Arc::new(Inner {
                alias: ctx.account_alias.clone(),
                config,
                api,
                http,
                endpoints,
                runtime,
                connected: AtomicBool::new(false),
                labels: Mutex::new(None),
            }),
        }
    }

    /// Revokes the stored authorization at Google (account removal). Best
    /// effort from the caller's point of view; errors are reported.
    pub async fn revoke(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        let creds = self.inner.api.tokens().credentials().await;
        crate::oauth::revoke_token(
            &self.inner.http,
            &self.inner.endpoints,
            &creds.refresh_token,
            self.inner.runtime.timeouts.request,
            cancel,
            self.inner.api.tokens().clock(),
        )
        .await
    }
}

#[async_trait]
impl ProviderAdapter for GmailAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Gmail
    }

    fn capabilities(&self) -> ProviderCapabilities {
        gmail_capabilities()
    }

    async fn connect(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let inner = &self.inner;
        let profile = inner.api.profile(cancel).await?;
        if !profile
            .email_address
            .eq_ignore_ascii_case(&inner.config.email_address)
        {
            return Err(ProviderError::auth(
                "The stored authorization belongs to a different Google account. Sign in again with the right account.",
            )
            .with_diagnostic("profile:address-mismatch"));
        }
        inner.fetch_labels(cancel).await?;
        inner.connected.store(true, Ordering::SeqCst);
        info!(op = "connect", "gmail account connected");
        Ok(())
    }

    async fn disconnect(&self, cancel: &CancellationToken) {
        let _ = cancel;
        self.inner.connected.store(false, Ordering::SeqCst);
        self.inner.http.close_idle();
        debug!(op = "disconnect", "gmail account disconnected");
    }

    fn tls_info(&self) -> Option<TlsInfo> {
        self.inner.http.tls_info(&self.inner.endpoints.gmail)
    }

    async fn list_mailboxes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderMailbox>, ProviderError> {
        self.inner.ensure(cancel)?;
        Ok(self.inner.fetch_labels(cancel).await?.mailboxes)
    }

    async fn list_identities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderIdentity>, ProviderError> {
        self.inner.ensure(cancel)?;
        crate::send::identities(&self.inner, cancel).await
    }

    async fn sync(
        &self,
        request: SyncRequest,
        cancel: &CancellationToken,
    ) -> Result<SyncBatch, ProviderError> {
        self.inner.ensure(cancel)?;
        crate::sync::sync(&self.inner, request, cancel).await
    }

    async fn fetch_raw(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Bytes, ProviderError> {
        self.inner.ensure(cancel)?;
        let message = self
            .inner
            .api
            .get_message(key, Format::Raw, cancel)
            .await?
            .ok_or_else(|| ProviderError::not_found("The message no longer exists in Gmail."))?;
        let raw = message.raw.as_deref().ok_or_else(|| {
            ProviderError::transient("Gmail sent an unreadable response.")
                .with_diagnostic("raw:missing")
        })?;
        crate::send::decode_base64url(raw)
            .map(Bytes::from)
            .ok_or_else(|| {
                ProviderError::transient("Gmail sent an unreadable response.")
                    .with_diagnostic("raw:encoding")
            })
    }

    async fn mutate(
        &self,
        mutation: &ProviderMutation,
        cancel: &CancellationToken,
    ) -> Result<MutationOutcome, ProviderError> {
        self.inner.ensure(cancel)?;
        crate::mutations::mutate(&self.inner, mutation, cancel).await
    }

    async fn save_draft(
        &self,
        request: SaveDraftRequest,
        cancel: &CancellationToken,
    ) -> Result<SavedDraft, ProviderError> {
        self.inner.ensure(cancel)?;
        crate::send::save_draft(&self.inner, request, cancel).await
    }

    async fn delete_draft(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        self.inner.ensure(cancel)?;
        crate::send::delete_draft(&self.inner, key, cancel).await
    }

    async fn send(
        &self,
        request: SendRequest,
        cancel: &CancellationToken,
    ) -> Result<SendOutcome, ProviderError> {
        self.inner.ensure(cancel)?;
        crate::send::send(&self.inner, request, cancel).await
    }

    async fn wait_for_changes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ChangeWait, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        // No push without Pub/Sub. A history poll here would only duplicate
        // the engine's own polling schedule, so the engine polls.
        Ok(ChangeWait::Unsupported)
    }
}
