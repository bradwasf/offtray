//! Test data only: `run --demo --demo-fixture FILE`.
//!
//! Delivers the synthetic messages of a fixture pack (the `fixtures/*.json`
//! format: `messages[].rawBase64`, for example the hostile-HTML pack) into
//! the personal demo account's inbox through the mock provider's own
//! delivery, so the real pipeline (sync, MIME parsing, sanitizing, the API
//! and the UI) handles them like any other mail. It exists for the
//! end-to-end suite; it is not an API option, it only works together with
//! `--demo` (mock accounts), and it touches no real provider.
//!
//! Delivery happens when the adapter connects and is idempotent: a message
//! whose Message-ID the mock mailbox already holds is not delivered again
//! (the mock provider persists delivered mail across restarts).
//!
//! One more test-only behaviour, for the "delivery uncertain" flow: with a
//! fixture loaded, a message whose subject contains [`UNCERTAIN_MARKER`] is
//! not handed to the mock provider and the send reports an ambiguous
//! outcome, as a dropped connection after submission would.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use base64::Engine as _;
use bytes::Bytes;
use offtray_contracts::api::{AccountTestResult, CreateAccountRequest, ImapSmtpSettings};
use offtray_contracts::capabilities::{
    ProviderCapabilities, ProviderKind, ProviderPreset, TlsInfo,
};
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, ChangeWait, MutationOutcome, ProviderAccountSetup,
    ProviderAdapter, ProviderError, ProviderFactory, ProviderIdentity, ProviderMailbox,
    ProviderMutation, ProviderOAuthFlow, ProviderSetupContext, SaveDraftRequest, SavedDraft,
    SendOutcome, SendRequest, SyncBatch, SyncRequest,
};
use offtray_provider_mock::{DeliverOptions, MockProvider, MockProviderFactory};

/// Subject marker that makes a send report an uncertain outcome (test data).
pub const UNCERTAIN_MARKER: &str = "[e2e:uncertain]";

/// Largest fixture file accepted.
const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
/// Most messages accepted from one pack.
const MAX_MESSAGES: usize = 1_000;

/// Raw messages from a fixture pack.
#[derive(Debug)]
pub struct FixtureMail {
    messages: Vec<Bytes>,
}

impl FixtureMail {
    pub fn len(&self) -> usize {
        self.messages.len()
    }

    pub fn is_empty(&self) -> bool {
        self.messages.is_empty()
    }
}

/// Reads a fixture pack. Errors never quote file content.
pub fn load(path: &Path) -> Result<Arc<FixtureMail>, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read it ({e})"))?;
    if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
        return Err("it is not a file of at most 32 MiB".into());
    }
    let text = std::fs::read(path).map_err(|e| format!("cannot read it ({e})"))?;
    let value: serde_json::Value =
        serde_json::from_slice(&text).map_err(|_| "it is not JSON".to_owned())?;
    let list = value
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .ok_or("it has no `messages` array")?;
    if list.len() > MAX_MESSAGES {
        return Err("it has too many messages".into());
    }
    let mut messages = Vec::with_capacity(list.len());
    for m in list {
        let b64 = m
            .get("rawBase64")
            .and_then(serde_json::Value::as_str)
            .ok_or("a message has no `rawBase64`")?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .map_err(|_| "a message is not valid base64".to_owned())?;
        messages.push(Bytes::from(raw));
    }
    Ok(Arc::new(FixtureMail { messages }))
}

/// The `Message-ID` header value of a raw message (header block only).
fn message_id(raw: &[u8]) -> Option<String> {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(raw.len());
    let head = String::from_utf8_lossy(&raw[..end]);
    head.split("\r\n").find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("message-id")
            .then(|| value.trim().to_owned())
    })
}

/// Whether the `Subject:` header of a raw message carries [`UNCERTAIN_MARKER`].
fn subject_has_marker(raw: &[u8]) -> bool {
    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end])
        .split("\r\n")
        .any(|line| {
            line.split_once(':').is_some_and(|(name, value)| {
                name.eq_ignore_ascii_case("subject") && value.contains(UNCERTAIN_MARKER)
            })
        })
}

/// The mock factory, delivering the fixture mail into personal accounts.
#[derive(Debug)]
pub struct FixtureMockFactory {
    inner: MockProviderFactory,
    mail: Arc<FixtureMail>,
}

impl FixtureMockFactory {
    pub fn new(inner: MockProviderFactory, mail: Arc<FixtureMail>) -> Self {
        Self { inner, mail }
    }
}

#[async_trait]
impl ProviderFactory for FixtureMockFactory {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }

    fn presets(&self) -> Vec<ProviderPreset> {
        self.inner.presets()
    }

    async fn setup(
        &self,
        request: &CreateAccountRequest,
        ctx: &ProviderSetupContext,
    ) -> Result<ProviderAccountSetup, ProviderError> {
        self.inner.setup(request, ctx).await
    }

    fn create_adapter(
        &self,
        ctx: AdapterContext,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        let personal = ctx
            .config
            .get("persona")
            .and_then(serde_json::Value::as_str)
            == Some("personal");
        let mock = self.inner.create_mock(&ctx)?;
        Ok(Arc::new(FixtureAdapter {
            inner: mock,
            mail: Arc::clone(&self.mail),
            // Only the personal account receives the fixture mail.
            delivered: AtomicBool::new(!personal),
        }))
    }

    async fn test_connection(
        &self,
        settings: &ImapSmtpSettings,
        cancel: &CancellationToken,
    ) -> Result<AccountTestResult, ProviderError> {
        self.inner.test_connection(settings, cancel).await
    }

    fn oauth(&self) -> Option<&dyn ProviderOAuthFlow> {
        self.inner.oauth()
    }
}

/// A mock adapter that delivers the fixture mail after its first connect.
#[derive(Debug)]
struct FixtureAdapter {
    inner: Arc<MockProvider>,
    mail: Arc<FixtureMail>,
    delivered: AtomicBool,
}

impl FixtureAdapter {
    fn deliver(&self) {
        if self.delivered.swap(true, Ordering::SeqCst) {
            return;
        }
        let server = self.inner.server();
        let mut n = 0usize;
        for raw in &self.mail.messages {
            if let Some(id) = message_id(raw) {
                let bare = id.trim_start_matches('<').trim_end_matches('>').to_owned();
                if !server.find_keys_by_message_id(&id).is_empty()
                    || !server.find_keys_by_message_id(&bare).is_empty()
                {
                    continue;
                }
            }
            if server
                .deliver(raw.clone(), &DeliverOptions::default())
                .is_ok()
            {
                n += 1;
            }
        }
        tracing::info!(target: "offtray_server", delivered = n, "demo fixture mail delivered (test data)");
    }
}

#[async_trait]
impl ProviderAdapter for FixtureAdapter {
    fn kind(&self) -> ProviderKind {
        self.inner.kind()
    }
    fn capabilities(&self) -> ProviderCapabilities {
        self.inner.capabilities()
    }
    async fn connect(&self, cancel: &CancellationToken) -> Result<(), ProviderError> {
        self.inner.connect(cancel).await?;
        self.deliver();
        Ok(())
    }
    async fn disconnect(&self, cancel: &CancellationToken) {
        self.inner.disconnect(cancel).await;
    }
    fn tls_info(&self) -> Option<TlsInfo> {
        self.inner.tls_info()
    }
    async fn list_mailboxes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderMailbox>, ProviderError> {
        self.inner.list_mailboxes(cancel).await
    }
    async fn list_identities(
        &self,
        cancel: &CancellationToken,
    ) -> Result<Vec<ProviderIdentity>, ProviderError> {
        self.inner.list_identities(cancel).await
    }
    async fn sync(
        &self,
        request: SyncRequest,
        cancel: &CancellationToken,
    ) -> Result<SyncBatch, ProviderError> {
        self.inner.sync(request, cancel).await
    }
    async fn fetch_raw(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<Bytes, ProviderError> {
        self.inner.fetch_raw(key, cancel).await
    }
    async fn mutate(
        &self,
        mutation: &ProviderMutation,
        cancel: &CancellationToken,
    ) -> Result<MutationOutcome, ProviderError> {
        self.inner.mutate(mutation, cancel).await
    }
    async fn save_draft(
        &self,
        request: SaveDraftRequest,
        cancel: &CancellationToken,
    ) -> Result<SavedDraft, ProviderError> {
        self.inner.save_draft(request, cancel).await
    }
    async fn delete_draft(
        &self,
        key: &str,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderError> {
        self.inner.delete_draft(key, cancel).await
    }
    async fn send(
        &self,
        request: SendRequest,
        cancel: &CancellationToken,
    ) -> Result<SendOutcome, ProviderError> {
        if subject_has_marker(&request.raw) {
            return Ok(SendOutcome {
                status: offtray_contracts::provider::SendStatus::Unknown,
                sent_copy: offtray_contracts::provider::SentCopy::None,
                rejected_recipients: Vec::new(),
                error: Some(offtray_contracts::provider::OutcomeError {
                    category: offtray_contracts::errors::ErrorCategory::Ambiguous,
                    message: "The connection closed after the message was handed over (test data)."
                        .to_owned(),
                }),
            });
        }
        self.inner.send(request, cancel).await
    }
    async fn wait_for_changes(
        &self,
        cancel: &CancellationToken,
    ) -> Result<ChangeWait, ProviderError> {
        self.inner.wait_for_changes(cancel).await
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn reads_the_hostile_pack_and_its_message_ids() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/hostile-html.json");
        let mail = load(&path).unwrap();
        assert_eq!(mail.len(), 18);
        for m in &mail.messages {
            assert!(message_id(m).is_some_and(|id| id.starts_with('<')));
        }
    }

    #[test]
    fn refuses_what_is_not_a_pack() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.json");
        std::fs::write(&p, b"{\"messages\":[{\"rawBase64\":\"***\"}]}").unwrap();
        assert!(load(&p).is_err());
        std::fs::write(&p, b"[]").unwrap();
        assert!(load(&p).is_err());
        assert!(load(dir.path()).is_err());
    }
}
