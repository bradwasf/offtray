//! Shared helpers for the Microsoft Graph adapter tests: fake setup,
//! in-memory host services, adapters wired to the fake through the
//! `test-endpoints` feature. Every value here is synthetic (reserved
//! `.example`/`.test` domains, `fake-` tokens).

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::missing_panics_doc
)]

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::provider::{
    AdapterContext, AdapterStateStore, CancellationToken, Clock, CredentialSink, ProviderAdapter,
    ProviderError, SecretJson, SyncBatch, SyncRequest, SystemClock,
};
use offtray_provider_graph::{
    GraphAdapter, GraphConfig, GraphCredentials, GraphProviderFactory, MAIL_READ_WRITE_SCOPE,
    MAIL_SEND_SCOPE, MicrosoftEndpoints, OFFLINE_ACCESS_SCOPE, QuotaOptions, RuntimeOptions,
    USER_READ_SCOPE,
};
use offtray_testkit_graph::{DeliverOptions, FakeGraph, FakeOptions, TokenPair};

/// A synthetic Application (client) ID.
pub const CLIENT_ID: &str = "00000000-0000-4000-8000-00000000c1d0";
pub const OWNER: &str = "owner@mailbox.example";
pub const TENANT: &str = "common";

/// Credentials saved through the sink, in order.
#[derive(Debug, Default)]
pub struct MemorySink {
    pub saved: Mutex<Vec<SecretJson>>,
    pub fail: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl CredentialSink for MemorySink {
    async fn save(&self, credentials: SecretJson) -> Result<(), ProviderError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(ProviderError::transient("secret store unavailable"));
        }
        self.saved.lock().unwrap().push(credentials);
        Ok(())
    }
}

impl MemorySink {
    pub fn last(&self) -> Option<GraphCredentials> {
        self.saved
            .lock()
            .unwrap()
            .last()
            .map(|s| GraphCredentials::from_secret(s).unwrap())
    }

    pub fn count(&self) -> usize {
        self.saved.lock().unwrap().len()
    }
}

#[derive(Debug, Default)]
pub struct MemoryState(Mutex<Option<String>>);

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

/// Wall clock plus a manual offset (to make tokens look expired).
#[derive(Debug, Default)]
pub struct OffsetClock(pub AtomicI64);

impl Clock for OffsetClock {
    fn now(&self) -> Instant {
        let base = SystemClock.now().as_millis();
        Instant::from_millis(base + self.0.load(Ordering::SeqCst)).unwrap()
    }
}

impl OffsetClock {
    pub fn advance(&self, d: Duration) {
        self.0
            .fetch_add(i64::try_from(d.as_millis()).unwrap(), Ordering::SeqCst);
    }
}

/// The fake's endpoints.
pub fn endpoints(fake: &FakeGraph) -> MicrosoftEndpoints {
    match fake.tls_host() {
        Some(host) => MicrosoftEndpoints::tls_fake(host, fake.addr(), fake.ca_pem()),
        None => MicrosoftEndpoints::plain_loopback(fake.addr()).unwrap(),
    }
}

/// Runtime for tests: the fake's endpoints and a pacer that does not slow tests.
pub fn runtime(fake: &FakeGraph) -> RuntimeOptions {
    let mut r = RuntimeOptions::default().with_endpoints(endpoints(fake));
    r.quota = QuotaOptions {
        requests_per_minute: 6_000_000,
        burst: 100_000,
    };
    r.timeouts.request = Duration::from_secs(10);
    r.timeouts.fetch_raw = Duration::from_secs(10);
    r.timeouts.send = Duration::from_secs(10);
    r.timeouts.connect = Duration::from_secs(5);
    r
}

pub async fn fake() -> FakeGraph {
    fake_with(FakeOptions::plain(OWNER)).await
}

pub async fn fake_with(options: FakeOptions) -> FakeGraph {
    let f = FakeGraph::start(options).await.unwrap();
    f.register_client(CLIENT_ID);
    f
}

pub fn granted_scopes() -> Vec<String> {
    vec![
        MAIL_READ_WRITE_SCOPE.to_owned(),
        MAIL_SEND_SCOPE.to_owned(),
        USER_READ_SCOPE.to_owned(),
        OFFLINE_ACCESS_SCOPE.to_owned(),
    ]
}

pub fn credentials(tokens: &TokenPair, expires_in_ms: i64) -> GraphCredentials {
    GraphCredentials {
        version: GraphCredentials::VERSION,
        client_id: CLIENT_ID.to_owned(),
        tenant: TENANT.to_owned(),
        refresh_token: tokens.refresh_token.clone(),
        access_token: Some(tokens.access_token.clone()),
        access_token_expires_at: Some(SystemClock.now().as_millis() + expires_in_ms),
        scopes: granted_scopes(),
    }
}

pub fn config(owner: &str) -> GraphConfig {
    GraphConfig {
        version: GraphConfig::VERSION,
        email_address: owner.to_owned(),
        display_name: "Owner".to_owned(),
        tenant: TENANT.to_owned(),
    }
}

/// An adapter for the fake's account, plus its host services.
pub struct Account {
    pub adapter: Arc<GraphAdapter>,
    pub sink: Arc<MemorySink>,
    pub clock: Arc<OffsetClock>,
    pub tokens: TokenPair,
}

pub fn account_with(
    fake: &FakeGraph,
    runtime: RuntimeOptions,
    creds: Option<GraphCredentials>,
) -> Account {
    account_for(fake, runtime, creds, OWNER)
}

pub fn account_for(
    fake: &FakeGraph,
    runtime: RuntimeOptions,
    creds: Option<GraphCredentials>,
    owner: &str,
) -> Account {
    let tokens = fake.issue_tokens(CLIENT_ID);
    let creds = creds.unwrap_or_else(|| credentials(&tokens, 3_600_000));
    let sink = Arc::new(MemorySink::default());
    let clock = Arc::new(OffsetClock::default());
    let ctx = AdapterContext {
        account_alias: "acct-test".to_owned(),
        config: config(owner).to_json(),
        credentials: creds.to_secret(),
        credential_sink: sink.clone(),
        state: Arc::new(MemoryState::default()),
        clock: clock.clone(),
    };
    let adapter = GraphProviderFactory::with_runtime(runtime)
        .build_adapter(&ctx)
        .unwrap();
    Account {
        adapter: Arc::new(adapter),
        sink,
        clock,
        tokens,
    }
}

pub fn account(fake: &FakeGraph) -> Account {
    account_with(fake, runtime(fake), None)
}

pub async fn connected(fake: &FakeGraph) -> Account {
    let a = account(fake);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    a
}

/// A small synthetic message.
pub fn raw_message(id: &str, subject: &str, extra_headers: &str) -> Bytes {
    Bytes::from(format!(
        "Message-ID: <{id}@mailbox.example>\r\nDate: Thu, 15 Jan 2026 12:00:00 +0000\r\nFrom: \"Rowan Testbed\" <rowan@mailbox.example>\r\nTo: owner@mailbox.example\r\n{extra_headers}Subject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSynthetic body of {id}.\r\n"
    ))
}

/// Delivers a synthetic message into `folder` (id or well-known name).
pub fn deliver(fake: &FakeGraph, id: &str, folder: &str, received_ms: i64) -> String {
    fake.deliver(
        raw_message(id, &format!("Subject {id}"), ""),
        &DeliverOptions {
            folder: folder.to_owned(),
            received_ms: Some(received_ms),
            ..DeliverOptions::default()
        },
    )
}

pub async fn pull(
    adapter: &dyn ProviderAdapter,
    cursor: Option<String>,
    batch: usize,
) -> Result<SyncBatch, ProviderError> {
    adapter
        .sync(
            SyncRequest {
                cursor,
                since: None,
                batch_size: batch,
            },
            &CancellationToken::new(),
        )
        .await
}

/// Pulls until caught up; returns every batch.
pub async fn pull_all(
    adapter: &dyn ProviderAdapter,
    cursor: Option<String>,
    batch: usize,
) -> Vec<SyncBatch> {
    let mut out = Vec::new();
    let mut cursor = cursor;
    loop {
        let b = pull(adapter, cursor.clone(), batch).await.unwrap();
        cursor = Some(b.cursor.clone());
        let more = b.more;
        out.push(b);
        if !more {
            return out;
        }
        assert!(out.len() < 10_000, "runaway sync");
    }
}

/// The adapter never asked for a permanent delete, and every `DELETE` it
/// made removed a draft.
pub fn assert_never_deletes_mail(fake: &FakeGraph) {
    assert_eq!(
        fake.permanent_delete_attempts(),
        0,
        "permanentDelete was called"
    );
    let non_drafts: Vec<_> = fake
        .deletes()
        .into_iter()
        .filter(|d| !d.was_draft)
        .collect();
    assert!(
        non_drafts.is_empty(),
        "a message that is not a draft was deleted: {non_drafts:?}"
    );
}

/// Every Graph request asked for immutable ids.
pub fn assert_immutable_ids(fake: &FakeGraph) {
    for r in fake.requests() {
        if r.route.is_api() {
            assert!(r.wants_immutable_ids(), "{:?} without ImmutableId", r.route);
        }
    }
}
