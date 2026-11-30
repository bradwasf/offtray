//! Shared helpers for the mock provider's integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::{
    AdapterContext, AdapterStateStore, CancellationToken, Clock, CredentialSink, ProviderAdapter,
    ProviderError, SecretJson,
};
use offtray_provider_mock::{
    DEMO_REFERENCE_NOW, DatasetSpec, MockMailServer, MockProvider, MockTime, Persona,
};
use offtray_testkit::conformance::{Mirror, SyncRun, run_sync, run_sync_from};
use offtray_testkit::mail::{Compose, compose};

/// 2026-11-30T14:00:00Z: two hours after the packs' reference instant.
pub fn now() -> Instant {
    Instant::from_millis(DEMO_REFERENCE_NOW.as_millis() + 2 * 3_600_000).unwrap()
}

pub fn cancel() -> CancellationToken {
    CancellationToken::new()
}

pub fn demo_server(persona: Persona, model: MailboxModel) -> Arc<MockMailServer> {
    MockMailServer::builder()
        .dataset(DatasetSpec::Demo(persona))
        .model(model)
        .time(MockTime::virtual_at(now()))
        .build()
        .unwrap()
}

pub async fn connected(server: &Arc<MockMailServer>) -> MockProvider {
    let p = MockProvider::new(Arc::clone(server));
    p.connect(&cancel()).await.unwrap();
    p
}

pub async fn initial(p: &dyn ProviderAdapter, mirror: &mut Mirror, batch: usize) -> SyncRun {
    run_sync_from(p, mirror, None, batch, None, &cancel())
        .await
        .unwrap()
}

pub async fn incremental(p: &dyn ProviderAdapter, mirror: &mut Mirror) -> SyncRun {
    run_sync(p, mirror, 100, &cancel()).await.unwrap()
}

pub fn category<T: std::fmt::Debug>(r: Result<T, ProviderError>) -> ErrorCategory {
    let e = r.expect_err("expected an error");
    assert!(!e.is_cancelled(), "unexpected cancellation");
    e.category
}

/// A fresh single-part message from a tester to the personal persona.
pub fn fresh(label: &str) -> Bytes {
    let from = EmailAddress {
        name: Some("Tester".into()),
        address: "tester@mock-test.example".into(),
    };
    let to = [EmailAddress {
        name: Some("Nora Castellan".into()),
        address: "nora.castellan@example.com".into(),
    }];
    Bytes::from(compose(&Compose {
        message_id: &format!("<{label}@mock-test.example>"),
        date_ms: now().as_millis(),
        from: &from,
        to: &to,
        subject: &format!("Fresh {label}"),
        text: &format!("Body of {label}\n"),
        in_reply_to: None,
        references: &[],
    }))
}

/* --------------------------------------------------------- host services */

#[derive(Debug, Default)]
pub struct MemoryState {
    pub value: Mutex<Option<String>>,
    pub saves: Mutex<u32>,
}

#[async_trait]
impl AdapterStateStore for MemoryState {
    async fn load(&self) -> Result<Option<String>, ProviderError> {
        Ok(self.value.lock().unwrap().clone())
    }
    async fn save(&self, value: String) -> Result<(), ProviderError> {
        *self.value.lock().unwrap() = Some(value);
        *self.saves.lock().unwrap() += 1;
        Ok(())
    }
}

impl MemoryState {
    pub fn saves(&self) -> u32 {
        *self.saves.lock().unwrap()
    }
}

#[derive(Debug, Default)]
pub struct NoSink;

#[async_trait]
impl CredentialSink for NoSink {
    async fn save(&self, _: SecretJson) -> Result<(), ProviderError> {
        Ok(())
    }
}

#[derive(Debug)]
pub struct FixedClock(pub Mutex<Instant>);

impl Clock for FixedClock {
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }
}

pub fn context(
    config: serde_json::Value,
    state: Arc<MemoryState>,
    clock: Arc<dyn Clock>,
) -> AdapterContext {
    AdapterContext {
        account_alias: "acct-test".into(),
        config,
        credentials: SecretJson::new(serde_json::json!({})),
        credential_sink: Arc::new(NoSink),
        state,
        clock,
    }
}
