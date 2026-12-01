//! Shared helpers for the Gmail adapter tests: fake setup, in-memory host
//! services, adapters wired to the fake through the `test-endpoints` feature.
//! Every value here is synthetic (reserved `.example`/`.test` domains,
//! `fake-` tokens).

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
use offtray_provider_gmail::{
    GMAIL_MODIFY_SCOPE, GmailAdapter, GmailConfig, GmailCredentials, GmailProviderFactory,
    GoogleEndpoints, QuotaOptions, RuntimeOptions,
};
use offtray_testkit_gmail::{DeliverOptions, FakeGmail, FakeOptions, TokenPair};

pub const CLIENT_ID: &str = "100000000001-fakeclient.apps.example.test";
pub const CLIENT_SECRET: &str = "fake-desktop-client-secret";
pub const OWNER: &str = "owner@mailbox.example";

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
    pub fn last(&self) -> Option<GmailCredentials> {
        self.saved
            .lock()
            .unwrap()
            .last()
            .map(|s| GmailCredentials::from_secret(s).unwrap())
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

/// Runtime for tests: the fake's endpoints and a quota high enough not to slow tests.
pub fn runtime(fake: &FakeGmail) -> RuntimeOptions {
    let endpoints = match fake.tls_host() {
        Some(host) => GoogleEndpoints::tls_fake(host, fake.addr(), fake.ca_pem()),
        None => GoogleEndpoints::plain_loopback(fake.addr()).unwrap(),
    };
    let mut r = RuntimeOptions::default().with_endpoints(endpoints);
    r.quota = QuotaOptions {
        units_per_minute: 60_000_000,
        burst_units: 1_000_000,
    };
    r.timeouts.request = Duration::from_secs(10);
    r.timeouts.fetch_raw = Duration::from_secs(10);
    r.timeouts.send = Duration::from_secs(10);
    r.timeouts.connect = Duration::from_secs(5);
    r
}

pub async fn fake() -> FakeGmail {
    let f = FakeGmail::start(FakeOptions::plain(OWNER)).await.unwrap();
    f.register_client(CLIENT_ID, Some(CLIENT_SECRET));
    f
}

pub fn credentials(tokens: &TokenPair, expires_in_ms: i64) -> GmailCredentials {
    GmailCredentials {
        version: GmailCredentials::VERSION,
        client_id: CLIENT_ID.to_owned(),
        client_secret: Some(CLIENT_SECRET.to_owned()),
        refresh_token: tokens.refresh_token.clone(),
        access_token: Some(tokens.access_token.clone()),
        access_token_expires_at: Some(SystemClock.now().as_millis() + expires_in_ms),
        scopes: vec![GMAIL_MODIFY_SCOPE.to_owned()],
    }
}

/// An adapter for the fake's account, plus its host services.
pub struct Account {
    pub adapter: Arc<GmailAdapter>,
    pub sink: Arc<MemorySink>,
    pub clock: Arc<OffsetClock>,
    pub tokens: TokenPair,
}

pub fn account_with(
    fake: &FakeGmail,
    runtime: RuntimeOptions,
    creds: Option<GmailCredentials>,
) -> Account {
    let tokens = fake.issue_tokens(CLIENT_ID);
    let creds = creds.unwrap_or_else(|| credentials(&tokens, 3_600_000));
    let sink = Arc::new(MemorySink::default());
    let clock = Arc::new(OffsetClock::default());
    let ctx = AdapterContext {
        account_alias: "acct-test".to_owned(),
        config: GmailConfig {
            version: GmailConfig::VERSION,
            email_address: OWNER.to_owned(),
            display_name: "Owner".to_owned(),
        }
        .to_json(),
        credentials: creds.to_secret(),
        credential_sink: sink.clone(),
        state: Arc::new(MemoryState::default()),
        clock: clock.clone(),
    };
    let adapter = GmailProviderFactory::with_runtime(runtime)
        .build_adapter(&ctx)
        .unwrap();
    Account {
        adapter: Arc::new(adapter),
        sink,
        clock,
        tokens,
    }
}

/// An adapter for an account with another address (conformance fixture).
pub fn account_with_owner(
    _fake: &FakeGmail,
    runtime: RuntimeOptions,
    owner: &str,
    tokens: &TokenPair,
) -> Arc<dyn ProviderAdapter> {
    let ctx = AdapterContext {
        account_alias: "acct-conformance".to_owned(),
        config: GmailConfig {
            version: GmailConfig::VERSION,
            email_address: owner.to_owned(),
            display_name: "Conformance Owner".to_owned(),
        }
        .to_json(),
        credentials: credentials(tokens, 3_600_000).to_secret(),
        credential_sink: Arc::new(MemorySink::default()),
        state: Arc::new(MemoryState::default()),
        clock: Arc::new(SystemClock),
    };
    Arc::new(
        GmailProviderFactory::with_runtime(runtime)
            .build_adapter(&ctx)
            .unwrap(),
    )
}

pub fn account(fake: &FakeGmail) -> Account {
    account_with(fake, runtime(fake), None)
}

pub async fn connected(fake: &FakeGmail) -> Account {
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

pub fn deliver(fake: &FakeGmail, id: &str, labels: &[&str], date_ms: i64) -> String {
    fake.deliver(
        raw_message(id, &format!("Subject {id}"), ""),
        &DeliverOptions {
            labels: labels.iter().map(|s| (*s).to_owned()).collect(),
            internal_date: Some(date_ms),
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

/// Requests the adapter made to a permanent-delete endpoint (must be none).
pub fn assert_no_delete(fake: &FakeGmail) {
    let deletes: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.route.is_delete())
        .collect();
    assert!(
        deletes.is_empty(),
        "permanent delete endpoint called: {deletes:?}"
    );
}
