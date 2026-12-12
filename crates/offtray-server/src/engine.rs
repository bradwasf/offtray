//! Composing the mail engine.
//!
//! With the `engine` feature the server calls the agreed constructor
//! `offtray_engine::build_engine(EngineDeps { store, secrets, providers,
//! clock, options })`. Without it (the engine crate does not export it yet)
//! [`UnavailableEngine`] stands in: reads that the server serves from
//! storage work, account lists are empty, and every operation that needs a
//! provider answers `unavailable`.

use std::sync::Arc;

use async_trait::async_trait;
use offtray_contracts::api::{
    AccountTestResult, ActionRequest, ActionResult, CreateAccountRequest, CreateDraftRequest,
    ImapSmtpSettings, OAuthAuthorization, OAuthCallbackQuery, ProviderCatalog, RawHeaders,
    ReauthorizeAccountRequest, RecipientSuggestQuery, SearchPage, SearchQuery, SendDraftRequest,
    StartOAuthRequest, UpdateAccountRequest, UpdateDraftRequest,
};
use offtray_contracts::domain::{Account, Draft, EmailAddress, MessageBody, OutboxItem};
use offtray_contracts::events::ServerEvent;
use offtray_contracts::provider::{Clock, ProviderFactory};
use offtray_contracts::{
    AccountId, ApiErrorCode, AttachmentId, DraftId, MessageId, OperationId, OutboxId,
};
use offtray_engine::{
    AttachmentContent, DraftAttachmentUpload, EngineError, EngineStatus, MailEngine,
};
use offtray_security::SecretStore;
use offtray_storage::Store;
use tokio::sync::broadcast;

/// The provider factories this build composes: the mock provider (demo
/// mode) and, with their features, generic IMAP + SMTP, Gmail and
/// Microsoft Graph.
pub fn provider_factories() -> Vec<Arc<dyn ProviderFactory>> {
    provider_factories_with(None)
}

/// Like [`provider_factories`]; with `fixture` (test data, `--demo-fixture`)
/// the mock factory delivers that mail into the personal demo account.
pub fn provider_factories_with(
    fixture: Option<Arc<crate::demo_fixture::FixtureMail>>,
) -> Vec<Arc<dyn ProviderFactory>> {
    let inner = offtray_provider_mock::MockProviderFactory::new(
        offtray_provider_mock::MockFactoryOptions::default(),
    );
    let mock: Arc<dyn ProviderFactory> = match fixture {
        Some(mail) => Arc::new(crate::demo_fixture::FixtureMockFactory::new(inner, mail)),
        None => Arc::new(inner),
    };
    #[cfg(feature = "imap")]
    let imap: Option<Arc<dyn ProviderFactory>> = Some(Arc::new(
        offtray_provider_imap::ImapSmtpProviderFactory::new(),
    ));
    #[cfg(not(feature = "imap"))]
    let imap: Option<Arc<dyn ProviderFactory>> = None;
    // Google's own endpoints, always (`GmailProviderFactory::new`).
    #[cfg(feature = "gmail")]
    let gmail: Option<Arc<dyn ProviderFactory>> =
        Some(Arc::new(offtray_provider_gmail::GmailProviderFactory::new()));
    #[cfg(not(feature = "gmail"))]
    let gmail: Option<Arc<dyn ProviderFactory>> = None;
    // Microsoft's own endpoints, always (`GraphProviderFactory::new`).
    #[cfg(feature = "graph")]
    let graph: Option<Arc<dyn ProviderFactory>> =
        Some(Arc::new(offtray_provider_graph::GraphProviderFactory::new()));
    #[cfg(not(feature = "graph"))]
    let graph: Option<Arc<dyn ProviderFactory>> = None;
    std::iter::once(mock)
        .chain(imap)
        .chain(gmail)
        .chain(graph)
        .collect()
}

/// Builds the engine for this process.
pub fn compose(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    clock: Arc<dyn Clock>,
) -> Arc<dyn MailEngine> {
    compose_with(store, secrets, clock, None)
}

/// [`compose`] with optional demo fixture mail (test data only).
pub fn compose_with(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    clock: Arc<dyn Clock>,
    fixture: Option<Arc<crate::demo_fixture::FixtureMail>>,
) -> Arc<dyn MailEngine> {
    compose_with_factories(store, secrets, clock, provider_factories_with(fixture))
}

/// The engine over explicit provider factories (tests compose fakes here).
pub fn compose_with_factories(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    clock: Arc<dyn Clock>,
    providers: Vec<Arc<dyn ProviderFactory>>,
) -> Arc<dyn MailEngine> {
    #[cfg(feature = "engine")]
    {
        offtray_engine::build_engine(offtray_engine::EngineDeps {
            store,
            secrets,
            providers,
            clock,
            options: offtray_engine::EngineOptions::default(),
        })
    }
    #[cfg(not(feature = "engine"))]
    {
        let _ = (store, secrets, clock);
        Arc::new(UnavailableEngine::new(&providers))
    }
}

/// Stand-in used until the real engine is composed (see module docs).
#[derive(Debug)]
pub struct UnavailableEngine {
    events: broadcast::Sender<ServerEvent>,
    catalog: ProviderCatalog,
}

impl UnavailableEngine {
    pub fn new(providers: &[Arc<dyn ProviderFactory>]) -> Self {
        let (events, _) = broadcast::channel(16);
        Self {
            events,
            catalog: ProviderCatalog {
                presets: providers.iter().flat_map(|p| p.presets()).collect(),
            },
        }
    }
}

fn unavailable() -> EngineError {
    EngineError::new(
        ApiErrorCode::Unavailable,
        "The mail engine is not part of this build of the server.",
    )
}

#[async_trait]
impl MailEngine for UnavailableEngine {
    async fn start(&self) -> Result<(), EngineError> {
        Ok(())
    }
    async fn stop(&self) {}
    fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.events.subscribe()
    }
    fn provider_catalog(&self) -> ProviderCatalog {
        self.catalog.clone()
    }
    async fn list_accounts(&self) -> Result<Vec<Account>, EngineError> {
        Ok(Vec::new())
    }
    async fn create_account(&self, _: CreateAccountRequest) -> Result<Account, EngineError> {
        Err(unavailable())
    }
    async fn update_account(
        &self,
        _: &AccountId,
        _: UpdateAccountRequest,
    ) -> Result<Account, EngineError> {
        Err(unavailable())
    }
    async fn remove_account(&self, _: &AccountId) -> Result<(), EngineError> {
        Err(unavailable())
    }
    async fn reauthorize_account(
        &self,
        _: &AccountId,
        _: ReauthorizeAccountRequest,
    ) -> Result<Account, EngineError> {
        Err(unavailable())
    }
    async fn request_sync(&self, _: &AccountId) -> Result<(), EngineError> {
        Err(unavailable())
    }
    async fn test_imap_smtp(&self, _: ImapSmtpSettings) -> Result<AccountTestResult, EngineError> {
        Err(unavailable())
    }
    async fn start_oauth(
        &self,
        _: StartOAuthRequest,
        _: String,
    ) -> Result<OAuthAuthorization, EngineError> {
        Err(unavailable())
    }
    async fn oauth_authorization(&self, _: &str) -> Result<OAuthAuthorization, EngineError> {
        Err(EngineError::new(
            ApiErrorCode::NotFound,
            "No such authorization.",
        ))
    }
    async fn complete_oauth(&self, _: OAuthCallbackQuery) -> bool {
        false
    }
    async fn message_body(&self, _: &MessageId, _: bool) -> Result<MessageBody, EngineError> {
        Err(unavailable())
    }
    async fn message_source(&self, _: &MessageId) -> Result<bytes::Bytes, EngineError> {
        Err(unavailable())
    }

    async fn raw_headers(&self, _: &MessageId) -> Result<RawHeaders, EngineError> {
        Err(unavailable())
    }
    async fn open_attachment(
        &self,
        _: &MessageId,
        _: &AttachmentId,
    ) -> Result<AttachmentContent, EngineError> {
        Err(unavailable())
    }
    async fn search(&self, _: SearchQuery) -> Result<SearchPage, EngineError> {
        Err(unavailable())
    }
    async fn suggest_recipients(
        &self,
        _: RecipientSuggestQuery,
    ) -> Result<Vec<EmailAddress>, EngineError> {
        Ok(Vec::new())
    }
    async fn unread_inbox_count(&self) -> Result<u64, EngineError> {
        Ok(0)
    }
    async fn status(&self) -> Result<EngineStatus, EngineError> {
        Ok(EngineStatus {
            accounts: Vec::new(),
            outbox_pending: 0,
        })
    }
    async fn perform_action(&self, _: ActionRequest) -> Result<ActionResult, EngineError> {
        Err(unavailable())
    }
    async fn undo_action(&self, _: &OperationId) -> Result<ActionResult, EngineError> {
        Err(unavailable())
    }
    async fn create_draft(&self, _: CreateDraftRequest) -> Result<Draft, EngineError> {
        Err(unavailable())
    }
    async fn update_draft(&self, _: &DraftId, _: UpdateDraftRequest) -> Result<Draft, EngineError> {
        Err(unavailable())
    }
    async fn delete_draft(&self, _: &DraftId) -> Result<(), EngineError> {
        Err(unavailable())
    }
    async fn add_draft_attachment(
        &self,
        _: &DraftId,
        _: DraftAttachmentUpload,
    ) -> Result<Draft, EngineError> {
        Err(unavailable())
    }
    async fn remove_draft_attachment(
        &self,
        _: &DraftId,
        _: &AttachmentId,
    ) -> Result<Draft, EngineError> {
        Err(unavailable())
    }
    async fn send_draft(
        &self,
        _: &DraftId,
        _: SendDraftRequest,
    ) -> Result<OutboxItem, EngineError> {
        Err(unavailable())
    }
    async fn list_outbox(&self) -> Result<Vec<OutboxItem>, EngineError> {
        Ok(Vec::new())
    }
    async fn cancel_outbox_item(&self, _: &OutboxId) -> Result<OutboxItem, EngineError> {
        Err(unavailable())
    }
    async fn resolve_outbox_item(
        &self,
        _: &OutboxId,
        _: offtray_contracts::domain::OutboxAction,
    ) -> Result<OutboxItem, EngineError> {
        Err(unavailable())
    }
}
