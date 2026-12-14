//! A small in-memory `MailEngine` double. Values come from the contract's
//! own synthetic examples (`packages/contracts/examples.json`), so every
//! response the server forwards is schema-valid; ids are checked against
//! the real store, so ownership rules are exercised for real.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Mutex, OnceLock};

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::api::{
    AccountTestResult, ActionRequest, ActionResult, CreateAccountRequest, CreateDraftRequest,
    ImapSmtpSettings, OAuthAuthorization, OAuthCallbackQuery, ProviderCatalog, RawHeaders,
    ReauthorizeAccountRequest, RecipientSuggestQuery, SearchPage, SearchQuery, SendDraftRequest,
    StartOAuthRequest, UpdateAccountRequest, UpdateDraftRequest,
};
use offtray_contracts::domain::{Account, Draft, EmailAddress, MessageBody, OutboxItem};
use offtray_contracts::events::ServerEvent;
use offtray_contracts::{
    AccountId, ApiErrorCode, AttachmentId, DraftId, MessageId, OperationId, OutboxId,
};
use offtray_engine::{
    AttachmentContent, DraftAttachmentUpload, EngineError, EngineStatus, MailEngine,
};
use offtray_storage::Store;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::broadcast;

const EXAMPLES: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/contracts/examples.json"
));

fn examples() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| serde_json::from_str(EXAMPLES).unwrap())
}

/// Example `index` of component `name`.
pub fn example<T: DeserializeOwned>(name: &str, index: usize) -> T {
    let v = examples()["schemas"][name][index]["value"].clone();
    serde_json::from_value(v).unwrap_or_else(|e| panic!("example {name}[{index}]: {e}"))
}

/// A subject that must never appear in an HTTP response (draft conflict).
pub const CONFLICT_CANARY: &str = "CANARY-conflict-subject-9f2c";

fn not_found() -> EngineError {
    EngineError::new(ApiErrorCode::NotFound, "Not found.")
}

#[derive(Debug)]
pub struct FakeEngine {
    pub events: broadcast::Sender<ServerEvent>,
    store: Store,
    pub calls: Mutex<Vec<&'static str>>,
    pub oauth_completed: Mutex<Vec<OAuthCallbackQuery>>,
    pub unread: Mutex<u64>,
    /// `(text, html)` every message body returns instead of the example.
    pub body_override: Mutex<Option<(Option<String>, Option<String>)>>,
}

impl FakeEngine {
    pub fn new(store: Store) -> Self {
        let (events, _) = broadcast::channel(16);
        Self {
            events,
            store,
            calls: Mutex::new(Vec::new()),
            oauth_completed: Mutex::new(Vec::new()),
            unread: Mutex::new(0),
            body_override: Mutex::new(None),
        }
    }

    fn called(&self, name: &'static str) {
        self.calls.lock().unwrap().push(name);
    }

    pub fn was_called(&self, name: &str) -> bool {
        self.calls.lock().unwrap().contains(&name)
    }

    async fn message_exists(&self, id: &MessageId) -> bool {
        let id = id.clone();
        self.store
            .read(move |rx| rx.messages().get(&id, None))
            .await
            .unwrap()
            .is_some()
    }

    async fn draft(&self, id: &DraftId) -> Result<Draft, EngineError> {
        let id = id.clone();
        self.store
            .read(move |rx| rx.drafts().get(&id, None))
            .await
            .unwrap()
            .ok_or_else(not_found)
    }

    async fn account_exists(&self, id: &AccountId) -> bool {
        let id = id.clone();
        self.store
            .read(move |rx| rx.accounts().exists(&id))
            .await
            .unwrap()
    }
}

#[async_trait]
impl MailEngine for FakeEngine {
    async fn start(&self) -> Result<(), EngineError> {
        Ok(())
    }
    async fn stop(&self) {}
    fn subscribe(&self) -> broadcast::Receiver<ServerEvent> {
        self.events.subscribe()
    }
    fn provider_catalog(&self) -> ProviderCatalog {
        example("ProviderCatalog", 0)
    }
    async fn list_accounts(&self) -> Result<Vec<Account>, EngineError> {
        Ok(vec![example("Account", 0), example("Account", 1)])
    }
    async fn create_account(&self, _: CreateAccountRequest) -> Result<Account, EngineError> {
        self.called("create_account");
        Ok(example("Account", 0))
    }
    async fn update_account(
        &self,
        id: &AccountId,
        _: UpdateAccountRequest,
    ) -> Result<Account, EngineError> {
        self.called("update_account");
        if !self.account_exists(id).await {
            return Err(not_found());
        }
        Ok(example("Account", 1))
    }
    async fn remove_account(&self, id: &AccountId) -> Result<(), EngineError> {
        if !self.account_exists(id).await {
            return Err(not_found());
        }
        self.called("remove_account");
        Ok(())
    }
    async fn reauthorize_account(
        &self,
        id: &AccountId,
        _: ReauthorizeAccountRequest,
    ) -> Result<Account, EngineError> {
        if !self.account_exists(id).await {
            return Err(not_found());
        }
        self.called("reauthorize_account");
        Ok(example("Account", 0))
    }
    async fn request_sync(&self, id: &AccountId) -> Result<(), EngineError> {
        self.called("request_sync");
        if self.account_exists(id).await {
            Ok(())
        } else {
            Err(not_found())
        }
    }
    async fn test_imap_smtp(&self, _: ImapSmtpSettings) -> Result<AccountTestResult, EngineError> {
        self.called("test_imap_smtp");
        Ok(example("AccountTestResult", 0))
    }
    async fn start_oauth(
        &self,
        _: StartOAuthRequest,
        redirect_uri: String,
    ) -> Result<OAuthAuthorization, EngineError> {
        let mut a: OAuthAuthorization = example("OAuthAuthorization", 0);
        a.redirect_uri = redirect_uri;
        Ok(a)
    }
    async fn oauth_authorization(&self, id: &str) -> Result<OAuthAuthorization, EngineError> {
        if id == "gone" {
            return Err(not_found());
        }
        Ok(example("OAuthAuthorization", 1))
    }
    async fn complete_oauth(&self, query: OAuthCallbackQuery) -> bool {
        let ok = query.state.as_deref() == Some("good-state") && query.code.is_some();
        self.oauth_completed.lock().unwrap().push(query);
        ok
    }
    async fn message_body(&self, id: &MessageId, _: bool) -> Result<MessageBody, EngineError> {
        if !self.message_exists(id).await {
            return Err(not_found());
        }
        self.called("message_body");
        let mut b: MessageBody = example("MessageBody", 0);
        b.message_id = id.clone();
        if let Some((text, html)) = self.body_override.lock().unwrap().clone() {
            b.text = text;
            b.html = html;
        }
        Ok(b)
    }
    async fn message_source(&self, id: &MessageId) -> Result<bytes::Bytes, EngineError> {
        if !self.message_exists(id).await {
            return Err(not_found());
        }
        Ok(bytes::Bytes::from_static(
            b"From: a@example.com\r\n\r\nsynthetic\r\n",
        ))
    }
    async fn raw_headers(&self, id: &MessageId) -> Result<RawHeaders, EngineError> {
        if !self.message_exists(id).await {
            return Err(not_found());
        }
        Ok(RawHeaders {
            message_id: id.clone(),
            headers: "Subject: synthetic\r\n".to_owned(),
        })
    }
    async fn open_attachment(
        &self,
        message: &MessageId,
        attachment: &AttachmentId,
    ) -> Result<AttachmentContent, EngineError> {
        let (m, a) = (message.clone(), attachment.clone());
        let stored = self
            .store
            .read(move |rx| rx.messages().attachment(&m, &a, None))
            .await
            .unwrap()
            .ok_or_else(not_found)?;
        Ok(AttachmentContent {
            meta: stored.meta,
            content: Bytes::from_static(b"<script>alert(1)</script>synthetic"),
        })
    }
    async fn search(&self, _: SearchQuery) -> Result<SearchPage, EngineError> {
        Ok(example("SearchPage", 1))
    }
    async fn suggest_recipients(
        &self,
        _: RecipientSuggestQuery,
    ) -> Result<Vec<EmailAddress>, EngineError> {
        Ok(vec![example("EmailAddress", 0)])
    }
    async fn unread_inbox_count(&self) -> Result<u64, EngineError> {
        Ok(*self.unread.lock().unwrap())
    }
    async fn status(&self) -> Result<EngineStatus, EngineError> {
        Ok(EngineStatus {
            accounts: Vec::new(),
            outbox_pending: 0,
        })
    }
    async fn perform_action(&self, request: ActionRequest) -> Result<ActionResult, EngineError> {
        self.called("perform_action");
        let mut r: ActionResult = example("ActionResult", 0);
        r.operation_id = request.operation_id;
        Ok(r)
    }
    async fn undo_action(&self, op: &OperationId) -> Result<ActionResult, EngineError> {
        self.called("undo_action");
        let mut r: ActionResult = example("ActionResult", 0);
        r.operation_id = op.clone();
        Ok(r)
    }
    async fn create_draft(&self, _: CreateDraftRequest) -> Result<Draft, EngineError> {
        self.called("create_draft");
        Ok(example("Draft", 1))
    }
    async fn update_draft(
        &self,
        id: &DraftId,
        r: UpdateDraftRequest,
    ) -> Result<Draft, EngineError> {
        self.called("update_draft");
        let mut current = self.draft(id).await?;
        if r.expected_revision == 999 {
            CONFLICT_CANARY.clone_into(&mut current.subject);
            let mut e = EngineError::new(ApiErrorCode::Conflict, "The draft changed elsewhere.");
            e.current_draft = Some(Box::new(current));
            return Err(e);
        }
        Ok(current)
    }
    async fn delete_draft(&self, id: &DraftId) -> Result<(), EngineError> {
        self.called("delete_draft");
        self.draft(id).await.map(|_| ())
    }
    async fn add_draft_attachment(
        &self,
        id: &DraftId,
        upload: DraftAttachmentUpload,
    ) -> Result<Draft, EngineError> {
        let d = self.draft(id).await?;
        assert!(!upload.filename.contains('/'));
        self.called("add_draft_attachment");
        Ok(d)
    }
    async fn remove_draft_attachment(
        &self,
        id: &DraftId,
        _: &AttachmentId,
    ) -> Result<Draft, EngineError> {
        self.called("remove_draft_attachment");
        self.draft(id).await
    }
    async fn send_draft(
        &self,
        id: &DraftId,
        _: SendDraftRequest,
    ) -> Result<OutboxItem, EngineError> {
        self.called("send_draft");
        self.draft(id).await?;
        Ok(example("OutboxItem", 0))
    }
    async fn list_outbox(&self) -> Result<Vec<OutboxItem>, EngineError> {
        Ok(vec![example("OutboxItem", 0)])
    }
    async fn cancel_outbox_item(&self, _: &OutboxId) -> Result<OutboxItem, EngineError> {
        self.called("cancel_outbox_item");
        Ok(example("OutboxItem", 1))
    }
    async fn resolve_outbox_item(
        &self,
        _: &OutboxId,
        _: offtray_contracts::domain::OutboxAction,
    ) -> Result<OutboxItem, EngineError> {
        self.called("resolve_outbox_item");
        Ok(example("OutboxItem", 0))
    }
}
