//! The provider traits are object safe, and a minimal in-memory adapter and
//! factory implementing them run under Tokio.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::similar_names
)]

use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::api::{AccountTestResult, CreateAccountRequest, ImapSmtpSettings};
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind, ProviderPreset, TlsInfo,
};
use offtray_contracts::domain::{MailboxKind, MailboxRole, SyncProgress};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::*;
use serde_json::json;

#[derive(Debug, Clone, Copy)]
struct FixedClock(Instant);

impl Clock for FixedClock {
    fn now(&self) -> Instant {
        self.0
    }
}

#[derive(Debug, Default)]
struct MemoryState(Mutex<Option<String>>);

#[async_trait]
impl AdapterStateStore for MemoryState {
    async fn load(&self) -> Result<Option<String>, ProviderError> {
        Ok(self.0.lock().unwrap().clone())
    }
    async fn save(&self, value: String) -> Result<(), ProviderError> {
        *self.0.lock().unwrap() = Some(value);
        Ok(())
    }
}

#[derive(Debug, Default)]
struct MemorySink(Mutex<Vec<SecretJson>>);

#[async_trait]
impl CredentialSink for MemorySink {
    async fn save(&self, credentials: SecretJson) -> Result<(), ProviderError> {
        self.0.lock().unwrap().push(credentials);
        Ok(())
    }
}

fn caps() -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: MailboxModel::Labels,
        native_threads: true,
        archive: true,
        trash: true,
        spam: true,
        r#move: false,
        copy: false,
        star: true,
        server_drafts: false,
        server_search: false,
        push: false,
        automatic_sent_copy: true,
        create_mailbox: false,
        send_as: false,
        incremental_sync: IncrementalSync::None,
    }
}

/// Five messages, delivered in batches; cursor = number of messages reported.
#[derive(Debug)]
struct DummyAdapter {
    connected: Mutex<bool>,
    ctx: AdapterContext,
}

impl DummyAdapter {
    fn ensure_connected(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        if *self.connected.lock().unwrap() {
            Ok(())
        } else {
            Err(ProviderError::not_connected())
        }
    }
}

const TOTAL: usize = 5;

#[async_trait]
impl ProviderAdapter for DummyAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Mock
    }

    fn capabilities(&self) -> ProviderCapabilities {
        caps()
    }

    async fn connect(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        *self.connected.lock().unwrap() = true;
        Ok(())
    }

    async fn disconnect(&self, _cancel: &CancellationToken) {
        *self.connected.lock().unwrap() = false;
    }

    fn tls_info(&self) -> Option<TlsInfo> {
        None
    }

    async fn list_mailboxes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderMailbox>, ProviderError> {
        self.ensure_connected(cancel)?;
        Ok(vec![ProviderMailbox {
            key: "INBOX".into(),
            kind: MailboxKind::Label,
            role: Some(MailboxRole::Inbox),
            name: "Inbox".into(),
            path: vec!["Inbox".into()],
            parent_key: None,
            selectable: true,
        }])
    }

    async fn list_identities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderIdentity>, ProviderError> {
        self.ensure_connected(cancel)?;
        Ok(vec![])
    }

    async fn sync(
        &self,
        request: SyncRequest,
        cancel: &CancellationToken,
    ) -> Result<SyncBatch, ProviderError> {
        self.ensure_connected(cancel)?;
        let start = match request.cursor.as_deref() {
            None => 0,
            Some(c) => c
                .parse::<usize>()
                .map_err(|_| ProviderError::invalid_cursor("Unreadable cursor."))?,
        };
        let end = (start + request.batch_size).min(TOTAL);
        let now = self.ctx.clock.now();
        let changes = (start..end)
            .map(|i| SyncChange::MessageUpsert {
                message: Box::new(ProviderMessage {
                    key: format!("m{i}"),
                    thread_key: Some("t0".into()),
                    mailbox_keys: vec!["INBOX".into()],
                    flags: ProviderMessageFlags::default(),
                    received_at: now,
                    size_bytes: 100,
                    headers: ProviderMessageHeaders {
                        message_id: Some(format!("<m{i}@example.com>")),
                        subject: format!("Synthetic {i}"),
                        ..ProviderMessageHeaders::default()
                    },
                    snippet: None,
                    has_attachments: Some(false),
                }),
            })
            .collect();
        Ok(SyncBatch {
            changes,
            cursor: end.to_string(),
            progress: Some(SyncProgress {
                done: end as u64,
                total: Some(TOTAL as u64),
            }),
            more: end < TOTAL,
        })
    }

    async fn fetch_raw(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Bytes, ProviderError> {
        self.ensure_connected(cancel)?;
        if key.starts_with('m') {
            Ok(Bytes::from(format!(
                "Message-ID: <{key}@example.com>\r\n\r\nbody\r\n"
            )))
        } else {
            Err(ProviderError::not_found("No such message."))
        }
    }

    async fn mutate(
        &self,
        mutation: &ProviderMutation,
        cancel: &CancellationToken,
    ) -> Result<MutationOutcome, ProviderError> {
        self.ensure_connected(cancel)?;
        let items = mutation
            .keys()
            .iter()
            .map(|key| match mutation {
                ProviderMutation::Move { .. } | ProviderMutation::RemoveMailbox { .. } => {
                    MutationItemOutcome {
                        key: key.clone(),
                        status: MutationItemStatus::Failed,
                        new_key: None,
                        new_mailbox_key: None,
                        error: Some(OutcomeError {
                            category: ErrorCategory::Unsupported,
                            message: "Not supported.".into(),
                        }),
                    }
                }
                _ => MutationItemOutcome {
                    key: key.clone(),
                    status: MutationItemStatus::Applied,
                    new_key: None,
                    new_mailbox_key: None,
                    error: None,
                },
            })
            .collect();
        Ok(MutationOutcome { items })
    }

    async fn save_draft(
        &self,
        _request: SaveDraftRequest,
        _cancel: &CancellationToken,
    ) -> Result<SavedDraft, ProviderError> {
        Err(ProviderError::unsupported("No server drafts."))
    }

    async fn delete_draft(
        &self,
        _key: &str,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        self.ensure_connected(cancel)
    }

    async fn send(
        &self,
        request: SendRequest,
        cancel: &CancellationToken,
    ) -> Result<SendOutcome, ProviderError> {
        self.ensure_connected(cancel)?;
        if request.identity_key != "default" {
            return Ok(SendOutcome {
                status: SendStatus::Rejected,
                sent_copy: SentCopy::None,
                rejected_recipients: vec![],
                error: Some(OutcomeError {
                    category: ErrorCategory::Permanent,
                    message: "Unknown identity.".into(),
                }),
            });
        }
        Ok(SendOutcome {
            status: SendStatus::Accepted,
            sent_copy: SentCopy::Provider,
            rejected_recipients: request
                .envelope
                .to
                .iter()
                .filter(|r| r.ends_with(".invalid"))
                .cloned()
                .collect(),
            error: None,
        })
    }
}

#[derive(Debug)]
struct DummyOAuth;

#[async_trait]
impl ProviderOAuthFlow for DummyOAuth {
    fn begin(&self, request: &OAuthBeginRequest) -> Result<OAuthBegin, ProviderError> {
        Ok(OAuthBegin {
            authorization_url: format!("https://auth.example.com/?client_id={}", request.client_id),
            state: "synthetic-state".into(),
            pending: SecretJson::new(json!({"verifier": "synthetic"})),
        })
    }

    async fn complete(
        &self,
        _pending: &SecretJson,
        code: &str,
        cancel: &CancellationToken,
    ) -> Result<OAuthCompletion, ProviderError> {
        if cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        Ok(OAuthCompletion {
            authorization: SecretJson::new(json!({"token": code})),
            email_address: "a@example.com".into(),
        })
    }
}

#[derive(Debug)]
struct DummyFactory {
    oauth: DummyOAuth,
}

#[async_trait]
impl ProviderFactory for DummyFactory {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Mock
    }

    fn presets(&self) -> Vec<ProviderPreset> {
        vec![]
    }

    async fn setup(
        &self,
        request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        if ctx.cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        match request {
            CreateAccountRequest::Mock(r) => Ok(ProviderAccountSetup {
                config: json!({"dataset": r.dataset}),
                credentials: SecretJson::default(),
                display_name: r.display_name.clone().unwrap_or_else(|| "Demo".into()),
                email_address: "demo@example.com".into(),
                preset_id: None,
            }),
            _ => Err(ProviderError::unsupported("Not a mock account.")),
        }
    }

    fn create_adapter(
        &self,
        ctx: AdapterContext,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        Ok(Arc::new(DummyAdapter {
            connected: Mutex::new(false),
            ctx,
        }))
    }

    fn oauth(&self) -> Option<&dyn ProviderOAuthFlow> {
        Some(&self.oauth)
    }
}

fn context() -> AdapterContext {
    AdapterContext {
        account_alias: "acct-1".into(),
        config: json!({}),
        credentials: SecretJson::new(json!({"password": "synthetic-password"})),
        credential_sink: Arc::new(MemorySink::default()),
        state: Arc::new(MemoryState::default()),
        clock: Arc::new(FixedClock(Instant::parse("2026-01-31T09:30:00Z").unwrap())),
    }
}

#[test]
fn traits_are_object_safe() {
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send_sync::<dyn ProviderAdapter>();
    assert_send_sync::<dyn ProviderFactory>();
    assert_send_sync::<dyn ProviderOAuthFlow>();
    assert_send_sync::<dyn CredentialSink>();
    assert_send_sync::<dyn AdapterStateStore>();
    assert_send_sync::<dyn Clock>();
    let factory: Arc<dyn ProviderFactory> = Arc::new(DummyFactory { oauth: DummyOAuth });
    let adapter: Arc<dyn ProviderAdapter> = factory.create_adapter(context()).unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    assert!(clock.now() > Instant::parse("2025-01-01T00:00:00Z").unwrap());
    assert_eq!(adapter.kind(), factory.kind());
    // Debug works through the trait objects and redacts credentials.
    let debug = format!("{factory:?} {adapter:?}");
    assert!(!debug.contains("synthetic-password"), "{debug}");
}

#[tokio::test]
async fn dummy_adapter_runs_the_pull_sync_loop() {
    let factory: Arc<dyn ProviderFactory> = Arc::new(DummyFactory { oauth: DummyOAuth });
    let adapter = factory.create_adapter(context()).unwrap();
    let cancel = CancellationToken::new();

    let err = adapter.list_mailboxes(&cancel).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Transient);
    assert!(!err.is_cancelled());

    adapter.connect(&cancel).await.unwrap();
    assert_eq!(adapter.list_mailboxes(&cancel).await.unwrap().len(), 1);

    // The engine loop: commit each batch with its cursor, continue while `more`.
    let mut cursor: Option<String> = None;
    let mut keys = Vec::new();
    loop {
        let batch = adapter
            .sync(
                SyncRequest {
                    cursor: cursor.clone(),
                    since: None,
                    batch_size: 2,
                },
                &cancel,
            )
            .await
            .unwrap();
        assert!(batch.changes.len() <= 2);
        for change in &batch.changes {
            if let SyncChange::MessageUpsert { message } = change {
                keys.push(message.key.clone());
            }
        }
        cursor = Some(batch.cursor);
        if !batch.more {
            break;
        }
    }
    assert_eq!(keys, ["m0", "m1", "m2", "m3", "m4"]);
    assert_eq!(cursor.as_deref(), Some("5"));

    let stale = adapter
        .sync(
            SyncRequest {
                cursor: Some("garbage".into()),
                since: None,
                batch_size: 2,
            },
            &cancel,
        )
        .await
        .unwrap_err();
    assert_eq!(stale.category, ErrorCategory::InvalidCursor);

    let raw = adapter.fetch_raw("m1", &cancel).await.unwrap();
    assert!(raw.starts_with(b"Message-ID: <m1@example.com>"));

    let outcome = adapter
        .mutate(
            &ProviderMutation::RemoveMailbox {
                keys: vec!["m1".into()],
                mailbox_key: "INBOX".into(),
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(outcome.items[0].status, MutationItemStatus::Failed);

    let send = SendRequest {
        raw: Bytes::from_static(b"Subject: hi\r\n\r\nhello\r\n"),
        envelope: Envelope {
            from: "a@example.com".into(),
            to: vec!["b@example.org".into(), "c@bad.invalid".into()],
        },
        identity_key: "default".into(),
        draft_key: None,
        message_id: "<s1@example.com>".into(),
    };
    let debug = format!("{send:?}");
    assert!(
        !debug.contains("hello") && !debug.contains("b@example.org"),
        "{debug}"
    );
    let sent = adapter.send(send.clone(), &cancel).await.unwrap();
    assert_eq!(sent.status, SendStatus::Accepted);
    assert_eq!(sent.rejected_recipients, ["c@bad.invalid"]);
    let refused = adapter
        .send(
            SendRequest {
                identity_key: "other".into(),
                ..send
            },
            &cancel,
        )
        .await
        .unwrap();
    assert_eq!(refused.status, SendStatus::Rejected);

    // Default methods.
    assert_eq!(
        adapter.wait_for_changes(&cancel).await.unwrap(),
        ChangeWait::Unsupported
    );
    let settings: ImapSmtpSettings = serde_json::from_value(json!({
        "imap": {"host": "imap.example.com", "port": 993, "security": "tls"},
        "smtp": {"host": "smtp.example.com", "port": 465, "security": "tls"},
        "auth": {"type": "password", "username": "u", "password": "p"},
    }))
    .unwrap();
    let test: Result<AccountTestResult, _> = factory.test_connection(&settings, &cancel).await;
    assert_eq!(test.unwrap_err().category, ErrorCategory::Unsupported);

    // OAuth through the factory.
    let flow = factory.oauth().unwrap();
    let begin = flow
        .begin(&OAuthBeginRequest {
            client_id: "client".into(),
            client_secret: Some("synthetic-secret".into()),
            redirect_uri: "http://127.0.0.1:1/api/v1/oauth/callback".into(),
            tenant: None,
        })
        .unwrap();
    assert!(!format!("{begin:?}").contains("synthetic"));
    let done = flow
        .complete(&begin.pending, "code", &cancel)
        .await
        .unwrap();
    let setup_ctx = ProviderSetupContext {
        cancel: cancel.clone(),
        clock: Arc::new(SystemClock),
        authorization: Some(done.authorization),
    };
    let request: CreateAccountRequest =
        serde_json::from_value(json!({"provider": "mock"})).unwrap();
    let setup = factory.setup(&request, &setup_ctx).await.unwrap();
    assert_eq!(setup.display_name, "Demo");

    adapter.disconnect(&cancel).await;
    adapter.disconnect(&cancel).await;
}

#[tokio::test]
async fn cancellation_is_distinguishable_from_failure() {
    let factory = DummyFactory { oauth: DummyOAuth };
    let adapter = factory.create_adapter(context()).unwrap();
    let cancel = CancellationToken::new();
    adapter.connect(&cancel).await.unwrap();
    let child = cancel.child_token();
    let waiter = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(5)).await;
        cancel.cancel();
    });
    child.cancelled().await;
    waiter.await.unwrap();
    let err = adapter.fetch_raw("m0", &child).await.unwrap_err();
    assert!(err.is_cancelled());
    let failure = adapter
        .fetch_raw("x", &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(!failure.is_cancelled());
    assert_eq!(failure.category, ErrorCategory::NotFound);
}

#[test]
fn provider_error_constructors() {
    let e = ProviderError::rate_limited("Quota reached.", Some(Duration::from_secs(5)))
        .with_diagnostic("HTTP 429");
    assert_eq!(e.category, ErrorCategory::RateLimited);
    assert_eq!(e.retry_after, Some(Duration::from_secs(5)));
    assert_eq!(e.to_string(), "Quota reached.");
    let cases = [
        (ProviderError::auth("x"), ErrorCategory::Auth),
        (ProviderError::transient("x"), ErrorCategory::Transient),
        (
            ProviderError::invalid_cursor("x"),
            ErrorCategory::InvalidCursor,
        ),
        (ProviderError::conflict("x"), ErrorCategory::Conflict),
        (ProviderError::not_found("x"), ErrorCategory::NotFound),
        (ProviderError::unsupported("x"), ErrorCategory::Unsupported),
        (ProviderError::tls("x"), ErrorCategory::Tls),
        (ProviderError::ambiguous("x"), ErrorCategory::Ambiguous),
        (ProviderError::permanent("x"), ErrorCategory::Permanent),
        (ProviderError::not_connected(), ErrorCategory::Transient),
        (ProviderError::cancelled(), ErrorCategory::Transient),
    ];
    for (err, category) in cases {
        assert_eq!(err.category, category);
    }
    let boxed: Box<dyn std::error::Error + Send + Sync> = Box::new(ProviderError::cancelled());
    assert!(
        boxed
            .downcast_ref::<ProviderError>()
            .unwrap()
            .is_cancelled()
    );
}

#[test]
fn provider_data_types_serialize_like_provider_ts() {
    let change = SyncChange::MessageMailboxes {
        key: "k".into(),
        add: vec!["A".into()],
        remove: vec![],
    };
    assert_eq!(
        serde_json::to_value(&change).unwrap(),
        json!({"type": "message_mailboxes", "key": "k", "add": ["A"], "remove": []})
    );
    let reset = SyncChange::MailboxReset {
        mailbox_key: "INBOX".into(),
    };
    assert_eq!(
        serde_json::to_value(&reset).unwrap(),
        json!({"type": "mailbox_reset", "mailboxKey": "INBOX"})
    );
    let m = ProviderMutation::SetFlags {
        keys: vec!["k".into()],
        add: vec![MutableFlag::Seen],
        remove: vec![MutableFlag::Flagged],
    };
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        json!({"type": "set_flags", "keys": ["k"], "add": ["seen"], "remove": ["flagged"]})
    );
    let mv = ProviderMutation::Move {
        keys: vec![],
        to_mailbox_key: "Archive".into(),
    };
    assert_eq!(
        serde_json::to_value(&mv).unwrap(),
        json!({"type": "move", "keys": [], "toMailboxKey": "Archive"})
    );
    let outcome = SendOutcome {
        status: SendStatus::Unknown,
        sent_copy: SentCopy::None,
        rejected_recipients: vec![],
        error: None,
    };
    assert_eq!(
        serde_json::to_value(&outcome).unwrap(),
        json!({"status": "unknown", "sentCopy": "none"})
    );
    let key: SecretKey = "account/01hx/imap".parse().unwrap();
    assert_eq!(
        serde_json::to_value(&key).unwrap(),
        json!("account/01hx/imap")
    );
}
