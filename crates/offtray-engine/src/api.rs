//! The engine boundary.
//!
//! The server depends on this trait only, never on engine internals, so the
//! HTTP layer can be built and tested against a double.

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::api::{
    AccountStatus, AccountTestResult, ActionRequest, ActionResult, CreateAccountRequest,
    CreateDraftRequest, ImapSmtpSettings, OAuthAuthorization, OAuthCallbackQuery, ProviderCatalog,
    RawHeaders, ReauthorizeAccountRequest, RecipientSuggestQuery, SearchPage, SearchQuery,
    SendDraftRequest, StartOAuthRequest, UpdateAccountRequest, UpdateDraftRequest,
};
use offtray_contracts::domain::{
    Account, AttachmentMeta, Draft, EmailAddress, MessageBody, OutboxItem,
};
use offtray_contracts::events::ServerEvent;
use offtray_contracts::{
    AccountId, ApiErrorCode, AttachmentId, DraftId, MessageId, OperationId, OutboxId,
};
use tokio::sync::broadcast;

/// A failure the HTTP layer maps one-to-one onto an `ApiError`.
///
/// `message` is display-safe: it never contains mail content, addresses,
/// credentials or raw provider output.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct EngineError {
    pub code: ApiErrorCode,
    pub message: String,
    /// Seconds the client should wait before retrying, for `rate_limited`.
    pub retry_after_seconds: Option<u64>,
    /// The current draft, on a revision conflict in `update_draft` or `send_draft`.
    pub current_draft: Option<Box<Draft>>,
}

impl EngineError {
    pub fn new(code: ApiErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            retry_after_seconds: None,
            current_draft: None,
        }
    }
}

/// Attachment bytes with their validated metadata.
#[derive(Debug, Clone)]
pub struct AttachmentContent {
    pub meta: AttachmentMeta,
    pub content: Bytes,
}

/// A file uploaded to a draft.
#[derive(Debug, Clone)]
pub struct DraftAttachmentUpload {
    pub filename: String,
    pub mime_type: String,
    pub content: Bytes,
}

/// The engine's part of the authenticated status endpoint.
#[derive(Debug, Clone)]
pub struct EngineStatus {
    pub accounts: Vec<AccountStatus>,
    pub outbox_pending: u64,
}

#[async_trait]
pub trait MailEngine: Send + Sync + std::fmt::Debug {
    /// Recover queues left by a previous run, then start sync workers and schedulers.
    async fn start(&self) -> Result<(), EngineError>;

    /// Stop workers and schedulers, let in-flight transactions finish and
    /// disconnect providers. Idempotent.
    async fn stop(&self);

    /// Events for the SSE stream. Events never carry mail content. A lagging
    /// receiver must treat a gap as "refetch everything".
    fn subscribe(&self) -> broadcast::Receiver<ServerEvent>;

    /* accounts */

    fn provider_catalog(&self) -> ProviderCatalog;

    /// Accounts with live sync state merged in.
    async fn list_accounts(&self) -> Result<Vec<Account>, EngineError>;

    async fn create_account(&self, request: CreateAccountRequest) -> Result<Account, EngineError>;

    async fn update_account(
        &self,
        account: &AccountId,
        patch: UpdateAccountRequest,
    ) -> Result<Account, EngineError>;

    /// Stops the worker, deletes credentials from the secret store and purges
    /// local data. Never touches mail at the provider.
    async fn remove_account(&self, account: &AccountId) -> Result<(), EngineError>;

    /// New credentials for an existing account, keeping its local data
    /// (re-authorisation). The provider checks them first and they must be
    /// for the same mailbox (`conflict` otherwise); nothing changes on any
    /// failure. On success the credentials replace the old ones in the secret
    /// store, the error state is cleared and the account's workers resume.
    async fn reauthorize_account(
        &self,
        account: &AccountId,
        request: ReauthorizeAccountRequest,
    ) -> Result<Account, EngineError>;

    /// Ask for a sync soon. Coalesces with one already running; never overlaps.
    async fn request_sync(&self, account: &AccountId) -> Result<(), EngineError>;

    /// Connection test that never sends mail.
    async fn test_imap_smtp(
        &self,
        settings: ImapSmtpSettings,
    ) -> Result<AccountTestResult, EngineError>;

    /* provider authorization: bring-your-own OAuth client */

    async fn start_oauth(
        &self,
        request: StartOAuthRequest,
        redirect_uri: String,
    ) -> Result<OAuthAuthorization, EngineError>;

    /// `not_found` once the authorization is gone.
    async fn oauth_authorization(
        &self,
        authorization_id: &str,
    ) -> Result<OAuthAuthorization, EngineError>;

    /// Handle the provider redirect. Returns only whether to show the success page.
    async fn complete_oauth(&self, query: OAuthCallbackQuery) -> bool;

    /* reading */

    /// Fetches and parses the body on demand, then sanitizes at read time.
    async fn message_body(
        &self,
        message: &MessageId,
        remote_images: bool,
    ) -> Result<MessageBody, EngineError>;
    /// The original source of a message (RFC 5322 bytes) for download.
    async fn message_source(&self, message: &MessageId) -> Result<bytes::Bytes, EngineError>;

    async fn raw_headers(&self, message: &MessageId) -> Result<RawHeaders, EngineError>;

    /// `attachment` must belong to `message`; otherwise `not_found`.
    async fn open_attachment(
        &self,
        message: &MessageId,
        attachment: &AttachmentId,
    ) -> Result<AttachmentContent, EngineError>;

    async fn search(&self, query: SearchQuery) -> Result<SearchPage, EngineError>;

    async fn suggest_recipients(
        &self,
        query: RecipientSuggestQuery,
    ) -> Result<Vec<EmailAddress>, EngineError>;

    /// Unread inbox conversations across accounts, for the Dock badge.
    async fn unread_inbox_count(&self) -> Result<u64, EngineError>;

    async fn status(&self) -> Result<EngineStatus, EngineError>;

    /* triage */

    /// Idempotent on `operation_id`: a replay returns the stored result.
    async fn perform_action(&self, request: ActionRequest) -> Result<ActionResult, EngineError>;

    async fn undo_action(&self, operation: &OperationId) -> Result<ActionResult, EngineError>;

    /* composing */

    async fn create_draft(&self, request: CreateDraftRequest) -> Result<Draft, EngineError>;

    /// A stale revision yields `conflict` with `current_draft` set.
    async fn update_draft(
        &self,
        draft: &DraftId,
        request: UpdateDraftRequest,
    ) -> Result<Draft, EngineError>;

    async fn delete_draft(&self, draft: &DraftId) -> Result<(), EngineError>;

    async fn add_draft_attachment(
        &self,
        draft: &DraftId,
        upload: DraftAttachmentUpload,
    ) -> Result<Draft, EngineError>;

    async fn remove_draft_attachment(
        &self,
        draft: &DraftId,
        attachment: &AttachmentId,
    ) -> Result<Draft, EngineError>;

    /// Queues the send behind the Undo Send window or at `send_at`.
    /// Idempotent on `idempotency_key`.
    async fn send_draft(
        &self,
        draft: &DraftId,
        request: SendDraftRequest,
    ) -> Result<OutboxItem, EngineError>;

    async fn list_outbox(&self) -> Result<Vec<OutboxItem>, EngineError>;

    /// Cancels a send not yet handed to the provider and restores its draft.
    async fn cancel_outbox_item(&self, outbox: &OutboxId) -> Result<OutboxItem, EngineError>;
    /// The owner's decision about an item that waits for one
    /// (`OutboxItem::actions`); `conflict` when it does not offer `action`.
    async fn resolve_outbox_item(
        &self,
        outbox: &OutboxId,
        action: offtray_contracts::domain::OutboxAction,
    ) -> Result<OutboxItem, EngineError>;
}
