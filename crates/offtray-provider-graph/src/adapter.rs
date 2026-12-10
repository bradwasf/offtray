//! `GraphAdapter`: the `ProviderAdapter` for one Microsoft account.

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

use crate::api::Api;
use crate::config::{GraphConfig, GraphCredentials, RuntimeOptions};
use crate::endpoints::MicrosoftEndpoints;
use crate::folders::{FolderSnapshot, WellKnown};
use crate::http::HttpClient;
use crate::message::parse_key;
use crate::pacer::Pacer;
use crate::tokens::TokenManager;

/// What the adapter supports. `archive` is false for a mailbox without an
/// Archive folder.
pub fn graph_capabilities(archive: bool) -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: MailboxModel::Folders,
        // `conversationId`.
        native_threads: true,
        archive,
        trash: true,
        spam: true,
        r#move: true,
        copy: true,
        star: true,
        server_drafts: true,
        // Graph can search, but the adapter contract has no search call yet.
        server_search: false,
        // Graph change notifications need a public HTTPS webhook; the engine
        // polls instead (see README, `wait_for_changes`).
        push: false,
        automatic_sent_copy: true,
        // The contract has no create-mailbox call yet.
        create_mailbox: false,
        // Sending as other addresses needs permissions Offtray does not ask for.
        send_as: false,
        incremental_sync: IncrementalSync::Delta,
    }
}

pub(crate) struct Inner {
    pub(crate) alias: String,
    pub(crate) config: GraphConfig,
    pub(crate) api: Arc<Api>,
    pub(crate) http: Arc<HttpClient>,
    pub(crate) endpoints: Arc<MicrosoftEndpoints>,
    pub(crate) runtime: RuntimeOptions,
    connected: AtomicBool,
    archive: AtomicBool,
    well_known: Mutex<Option<WellKnown>>,
    folders: Mutex<Option<FolderSnapshot>>,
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

    /// The well-known folders, looked up once per connection.
    pub(crate) async fn well_known(
        &self,
        cancel: &CancellationToken,
    ) -> Result<WellKnown, ProviderError> {
        if let Some(wk) = lock(&self.well_known).clone() {
            return Ok(wk);
        }
        let wk = WellKnown::fetch(&self.api, cancel).await?;
        self.archive.store(wk.archive.is_some(), Ordering::SeqCst);
        *lock(&self.well_known) = Some(wk.clone());
        Ok(wk)
    }

    /// Lists the folders and refreshes the cache. Returns the snapshot and
    /// the number of requests made.
    pub(crate) async fn fetch_folders(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(FolderSnapshot, usize), ProviderError> {
        let wk = self.well_known(cancel).await?;
        let (folders, requests) = crate::folders::list(&self.api, cancel).await?;
        let snapshot = crate::folders::snapshot(&folders, &wk);
        *lock(&self.folders) = Some(snapshot.clone());
        Ok((snapshot, requests))
    }

    /// The cached folders, listed when there is no cache or `key` is unknown.
    pub(crate) async fn folders_with(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<FolderSnapshot, ProviderError> {
        if let Some(s) = lock(&self.folders).as_ref()
            && s.contains(key)
        {
            return Ok(s.clone());
        }
        Ok(self.fetch_folders(cancel).await?.0)
    }

    /// True when `id` is a folder of the last listing.
    pub(crate) fn knows_folder(&self, id: &str) -> bool {
        lock(&self.folders).as_ref().is_some_and(|s| s.contains(id))
            || lock(&self.well_known)
                .as_ref()
                .is_some_and(|w| w.hidden.contains(id))
    }
}

/// The Microsoft Graph adapter of one account.
pub struct GraphAdapter {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for GraphAdapter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GraphAdapter")
            .field("account_alias", &self.inner.alias)
            .finish_non_exhaustive()
    }
}

impl GraphAdapter {
    pub(crate) fn new(
        ctx: &AdapterContext,
        config: GraphConfig,
        credentials: GraphCredentials,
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
                archive: AtomicBool::new(true),
                well_known: Mutex::new(None),
                folders: Mutex::new(None),
            }),
        }
    }
}

#[async_trait]
impl ProviderAdapter for GraphAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::MicrosoftGraph
    }

    fn capabilities(&self) -> ProviderCapabilities {
        graph_capabilities(self.inner.archive.load(Ordering::SeqCst))
    }

    async fn connect(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        let inner = &self.inner;
        let me = inner.api.me(cancel).await?;
        let matches = me
            .address()
            .is_some_and(|a| a.eq_ignore_ascii_case(&inner.config.email_address));
        if !matches {
            return Err(ProviderError::auth(
                "The stored authorization belongs to a different Microsoft account. Sign in again with the right account.",
            )
            .with_diagnostic("profile:address-mismatch"));
        }
        // Fresh well-known lookup and listing for this connection.
        *lock(&inner.well_known) = None;
        inner.fetch_folders(cancel).await?;
        inner.connected.store(true, Ordering::SeqCst);
        info!(op = "connect", "microsoft account connected");
        Ok(())
    }

    async fn disconnect(&self, cancel: &CancellationToken) {
        let _ = cancel;
        self.inner.connected.store(false, Ordering::SeqCst);
        self.inner.http.close_idle();
        debug!(op = "disconnect", "microsoft account disconnected");
    }

    fn tls_info(&self) -> Option<TlsInfo> {
        self.inner.http.tls_info(&self.inner.endpoints.graph)
    }

    async fn list_mailboxes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderMailbox>, ProviderError> {
        self.inner.ensure(cancel)?;
        Ok(self.inner.fetch_folders(cancel).await?.0.mailboxes)
    }

    async fn list_identities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderIdentity>, ProviderError> {
        self.inner.ensure(cancel)?;
        Ok(crate::send::identities(&self.inner))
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
        let gone = || ProviderError::not_found("The message no longer exists in the mailbox.");
        let (_, id) = parse_key(key).ok_or_else(gone)?;
        self.inner.api.raw(id, cancel).await?.ok_or_else(gone)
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
        // Change notifications need a publicly reachable HTTPS endpoint,
        // which a private server does not have. The engine polls.
        Ok(ChangeWait::Unsupported)
    }
}
