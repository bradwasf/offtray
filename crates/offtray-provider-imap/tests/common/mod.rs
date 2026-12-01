//! Test harness: the fake IMAP server and SMTP sink (child process) with a
//! runtime test PKI, an injected resolver that maps the test host names to
//! 127.0.0.1, and adapter construction through the real factory.
//!
//! The control surface addresses messages by RFC Message-ID (deliver, set
//! flags externally, remove externally, reset a folder, read sent
//! envelopes) so the shared adapter conformance suite can drive it.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::missing_panics_doc,
    clippy::assert_is_empty,
    clippy::unused_self
)]

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::Instant;
use offtray_contracts::capabilities::{ServerEndpoint, TransportSecurity};
use offtray_contracts::provider::{
    AdapterContext, AdapterStateStore, CancellationToken, CredentialSink, ProviderAdapter,
    ProviderError, SecretJson, SyncBatch, SyncChange, SyncRequest, SystemClock,
};
use offtray_provider_imap::endpoint::{ResolveError, Resolver};
use offtray_provider_imap::{
    Backoff, ImapSmtpAdapter, ImapSmtpConfig, ImapSmtpProviderFactory, RuntimeOptions, Timeouts,
};
use offtray_testkit_protocols::{
    CertVariant, DEFAULT_PASSWORD, DEFAULT_USER, FakeServers, FlagMode, IMAP_HOST, ImapServer,
    ImapStartRequest, Pki, PkiRequest, ReceivedMessage, SMTP_HOST, SmtpServer, SmtpStartRequest,
    SyntheticMessage, TlsMode, TlsSpec, User,
};

pub const USER: &str = DEFAULT_USER;
pub const PASSWORD: &str = DEFAULT_PASSWORD;
pub const DAY: i64 = 86_400_000;
/// 2026-06-01T00:00:00Z
pub const BASE: i64 = 1_780_272_000_000;

/// Resolves the test host names to loopback; everything else is unknown.
#[derive(Debug, Default)]
pub struct TestResolver {
    pub overrides: Mutex<HashMap<String, Vec<IpAddr>>>,
}

#[async_trait]
impl Resolver for TestResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        if let Some(v) = self.overrides.lock().unwrap().get(host) {
            return Ok(v.clone());
        }
        if host == IMAP_HOST || host == SMTP_HOST {
            return Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        }
        Err(ResolveError::NotFound)
    }
}

#[derive(Debug)]
struct NoopSink;
#[async_trait]
impl CredentialSink for NoopSink {
    async fn save(&self, _credentials: SecretJson) -> Result<(), ProviderError> {
        Ok(())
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

pub fn fast_timeouts() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(5),
        operation: Duration::from_secs(5),
        smtp_command: Duration::from_secs(5),
        smtp_data: Duration::from_secs(5),
    }
}

/// Server profile of one harness.
#[derive(Debug, Clone)]
pub struct Profile {
    pub imap_mode: TlsMode,
    pub smtp_mode: TlsMode,
    pub certificate: CertVariant,
    /// Certificate of the SMTP sink when different from IMAP's.
    pub smtp_certificate: Option<CertVariant>,
    /// Replaces the default capability list.
    pub capabilities: Option<Vec<&'static str>>,
    pub disable: Vec<&'static str>,
    /// Server TLS constraints: (min, max) versions and OpenSSL group list.
    pub versions: Option<(&'static str, &'static str)>,
    pub curve: Option<&'static str>,
    /// Accounts of the IMAP fake / SMTP sink (default: `USER`/`PASSWORD`).
    pub imap_users: Option<Vec<User>>,
    pub smtp_users: Option<Vec<User>>,
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            imap_mode: TlsMode::Implicit,
            smtp_mode: TlsMode::Implicit,
            certificate: CertVariant::Valid,
            smtp_certificate: None,
            capabilities: None,
            disable: Vec::new(),
            versions: None,
            curve: None,
            imap_users: None,
            smtp_users: None,
        }
    }
}

impl Profile {
    /// Every extension the adapter uses.
    pub fn full() -> Self {
        Self::default()
    }

    /// `IMAP4rev1` and `AUTH=PLAIN` only: no MOVE, UIDPLUS, CONDSTORE, IDLE, SPECIAL-USE.
    pub fn minimal() -> Self {
        Self {
            capabilities: Some(vec!["IMAP4rev1", "AUTH=PLAIN"]),
            ..Self::default()
        }
    }
}

pub struct Harness {
    pub fakes: FakeServers,
    pub pki: Pki,
    pub imap: ImapServer,
    pub smtp: SmtpServer,
    pub profile: Profile,
    pub resolver: Arc<TestResolver>,
    pub factory: ImapSmtpProviderFactory,
}

fn tls_spec(mode: TlsMode, pki: &Pki, profile: &Profile) -> TlsSpec {
    let mut spec = TlsSpec::with_mode(mode, (mode != TlsMode::Plaintext).then_some(pki));
    if mode != TlsMode::Plaintext {
        if let Some((min, max)) = profile.versions {
            spec = spec.versions(min, max);
        }
        if let Some(curve) = profile.curve {
            spec = spec.ecdh_curve(curve);
        }
    }
    spec
}

impl Harness {
    /// `None` when protocol tests are skipped (`OFFTRAY_SKIP_PROTOCOL_TESTS=1`).
    pub async fn start(profile: Profile) -> Option<Self> {
        let fakes = match FakeServers::spawn_or_skip("offtray-provider-imap").await {
            Ok(Some(f)) => f,
            Ok(None) => return None,
            Err(e) => panic!("protocol fakes unavailable: {e}"),
        };
        let pki = fakes
            .pki_create(&PkiRequest::new().variant(profile.certificate))
            .await
            .unwrap();
        let smtp_pki = match profile.smtp_certificate {
            Some(v) => fakes
                .pki_create(&PkiRequest::new().variant(v))
                .await
                .unwrap(),
            None => pki.clone(),
        };
        let mut imap_request = ImapStartRequest::new(tls_spec(profile.imap_mode, &pki, &profile));
        if let Some(caps) = &profile.capabilities {
            imap_request = imap_request.capabilities(caps);
        }
        if !profile.disable.is_empty() {
            imap_request = imap_request.disable(&profile.disable);
        }
        if let Some(users) = &profile.imap_users {
            imap_request = imap_request.users(users.clone());
        }
        let imap = fakes.imap_start(&imap_request).await.unwrap();
        let mut smtp_request =
            SmtpStartRequest::new(tls_spec(profile.smtp_mode, &smtp_pki, &profile));
        if let Some(users) = &profile.smtp_users {
            smtp_request = smtp_request.users(users.clone());
        }
        let smtp = fakes.smtp_start(&smtp_request).await.unwrap();
        let resolver = Arc::new(TestResolver::default());
        let factory = ImapSmtpProviderFactory::with_runtime(RuntimeOptions {
            resolver: Arc::clone(&resolver) as Arc<dyn Resolver>,
            timeouts: fast_timeouts(),
            idle_keepalive: Duration::from_mins(25),
            reconnect_backoff: Backoff {
                initial: Duration::from_millis(20),
                max: Duration::from_millis(100),
            },
            flag_poll_limit: 500,
            assume_automatic_sent_copy: false,
        });
        Some(Self {
            fakes,
            pki,
            imap,
            smtp,
            profile,
            resolver,
            factory,
        })
    }

    pub fn with_runtime(&mut self, f: impl FnOnce(&mut RuntimeOptions)) {
        let mut runtime = self.factory.runtime().clone();
        f(&mut runtime);
        self.factory = ImapSmtpProviderFactory::with_runtime(runtime);
    }

    pub fn imap_endpoint(&self) -> ServerEndpoint {
        ServerEndpoint {
            host: IMAP_HOST.to_owned(),
            port: self.imap.port,
            security: if self.profile.imap_mode == TlsMode::Starttls {
                TransportSecurity::Starttls
            } else {
                TransportSecurity::Tls
            },
        }
    }

    pub fn smtp_endpoint(&self) -> ServerEndpoint {
        ServerEndpoint {
            host: SMTP_HOST.to_owned(),
            port: self.smtp.port,
            security: if self.profile.smtp_mode == TlsMode::Starttls {
                TransportSecurity::Starttls
            } else {
                TransportSecurity::Tls
            },
        }
    }

    /// Custom account on the fakes: private-network approval (loopback,
    /// ephemeral ports) and the test CA.
    pub fn config(&self) -> ImapSmtpConfig {
        ImapSmtpConfig {
            version: ImapSmtpConfig::VERSION,
            imap: self.imap_endpoint(),
            smtp: self.smtp_endpoint(),
            username: USER.to_owned(),
            smtp_username: None,
            imap_username_form: None,
            email_address: USER.to_owned(),
            display_name: "Test User".to_owned(),
            preset_id: Some("custom".to_owned()),
            allow_private_network: true,
            extra_ca_pem: Some(self.pki.ca_cert_pem.clone()),
        }
    }

    pub fn context(&self, config: &ImapSmtpConfig, password: &str) -> AdapterContext {
        AdapterContext {
            account_alias: "acct-1".to_owned(),
            config: serde_json::to_value(config).unwrap(),
            credentials: SecretJson::new(serde_json::json!({ "password": password })),
            credential_sink: Arc::new(NoopSink),
            state: Arc::new(MemoryState::default()),
            clock: Arc::new(SystemClock),
        }
    }

    pub fn adapter_with(&self, config: &ImapSmtpConfig, password: &str) -> ImapSmtpAdapter {
        self.factory
            .build_adapter(&self.context(config, password))
            .unwrap()
    }

    pub fn adapter(&self) -> ImapSmtpAdapter {
        self.adapter_with(&self.config(), PASSWORD)
    }

    /// A connected adapter.
    pub async fn connected(&self) -> ImapSmtpAdapter {
        let adapter = self.adapter();
        adapter.connect(&cancel()).await.unwrap();
        adapter
    }

    /* ------------------------------------------- control by Message-ID */

    /// Delivers a message as another client would; returns its UID.
    pub async fn deliver(&self, folder: &str, message: &SyntheticMessage, flags: &[&str]) -> u32 {
        self.fakes
            .imap_add_message(
                &self.imap,
                folder,
                &message.to_bytes(),
                flags,
                Some(message.date_ms),
            )
            .await
            .unwrap()
            .uid
    }

    /// Seeds `count` messages, one day apart, starting at `BASE + start_day`.
    pub async fn seed(&self, folder: &str, count: i64, start_day: i64) {
        for i in 0..count {
            let msg = SyntheticMessage::new(&format!("{folder} {i}"))
                .message_id(&format!(
                    "<{}-{i}@example.test>",
                    folder.replace(['/', ' '], "-")
                ))
                .date_ms(BASE + (start_day + i) * DAY);
            self.deliver(folder, &msg, &[]).await;
        }
    }

    pub async fn uid_of(&self, folder: &str, message_id: &str) -> Option<u32> {
        let messages = self
            .fakes
            .imap_messages(&self.imap, folder, true)
            .await
            .ok()?;
        messages.messages.iter().find_map(|m| {
            let raw = String::from_utf8_lossy(&m.raw().unwrap_or_default()).to_string();
            raw.lines()
                .any(|l| {
                    l.to_ascii_lowercase().starts_with("message-id:") && l.contains(message_id)
                })
                .then_some(m.uid)
        })
    }

    pub async fn set_flags_external(&self, folder: &str, message_id: &str, flags: &[&str]) {
        let uid = self.uid_of(folder, message_id).await.expect("message");
        self.fakes
            .imap_set_flags(&self.imap, folder, uid, flags, FlagMode::Set)
            .await
            .unwrap();
    }

    pub async fn remove_external(&self, folder: &str, message_id: &str) {
        let uid = self.uid_of(folder, message_id).await.expect("message");
        self.fakes
            .imap_remove_message(&self.imap, folder, uid)
            .await
            .unwrap();
    }

    /// UIDVALIDITY change ("expire/reset" the folder's identity).
    pub async fn reset_folder(&self, folder: &str) -> u32 {
        self.fakes
            .imap_bump_uid_validity(&self.imap, folder)
            .await
            .unwrap()
    }

    pub async fn sent_envelopes(&self) -> Vec<ReceivedMessage> {
        self.fakes.smtp_messages(&self.smtp, false).await.unwrap()
    }

    pub async fn messages(&self, folder: &str) -> Vec<offtray_testkit_protocols::StoredMessage> {
        self.fakes
            .imap_messages(&self.imap, folder, false)
            .await
            .unwrap()
            .messages
    }

    pub async fn commands(&self, name: &str) -> Vec<offtray_testkit_protocols::CommandLogEntry> {
        self.fakes
            .imap_command_log(&self.imap, Some(name))
            .await
            .unwrap()
    }

    pub async fn all_commands(&self) -> Vec<offtray_testkit_protocols::CommandLogEntry> {
        self.fakes.imap_command_log(&self.imap, None).await.unwrap()
    }

    /// No flag-setting fetch, no plain EXPUNGE and no CLOSE was issued, and
    /// no message had `\Seen` set by a fetch.
    pub async fn assert_clean(&self) {
        let flag_setting = self
            .fakes
            .imap_flag_setting_fetches(&self.imap)
            .await
            .unwrap();
        assert!(
            flag_setting.is_empty(),
            "flag-setting fetches: {flag_setting:?}"
        );
        let expunges = self.fakes.imap_global_expunges(&self.imap).await.unwrap();
        assert!(expunges.is_empty(), "global expunges: {expunges:?}");
        let seen = self.fakes.imap_seen_by_fetch(&self.imap).await.unwrap();
        assert!(seen.is_empty(), "seen by fetch: {seen:?}");
    }

    pub async fn finish(self) {
        self.assert_clean().await;
        self.fakes.shutdown().await;
    }
}

pub fn cancel() -> CancellationToken {
    CancellationToken::new()
}

pub fn request(cursor: Option<String>, since: Option<i64>, batch_size: usize) -> SyncRequest {
    SyncRequest {
        cursor,
        since: since.map(|ms| Instant::from_millis(ms).unwrap()),
        batch_size,
    }
}

/// Pulls until `more` is false.
pub async fn drain(
    adapter: &ImapSmtpAdapter,
    cursor: Option<String>,
    since: Option<i64>,
    batch_size: usize,
) -> Vec<SyncBatch> {
    let mut batches = Vec::new();
    let mut cursor = cursor;
    loop {
        let batch = adapter
            .sync(request(cursor.clone(), since, batch_size), &cancel())
            .await
            .unwrap();
        assert!(batch.changes.len() <= batch_size.max(1));
        cursor = Some(batch.cursor.clone());
        let more = batch.more;
        batches.push(batch);
        if !more {
            return batches;
        }
        assert!(batches.len() < 10_000, "sync does not terminate");
    }
}

pub fn changes(batches: &[SyncBatch]) -> Vec<SyncChange> {
    batches.iter().flat_map(|b| b.changes.clone()).collect()
}

pub fn upserts(changes: &[SyncChange]) -> Vec<offtray_contracts::provider::ProviderMessage> {
    changes
        .iter()
        .filter_map(|c| match c {
            SyncChange::MessageUpsert { message } => Some((**message).clone()),
            _ => None,
        })
        .collect()
}

pub fn last_cursor(batches: &[SyncBatch]) -> Option<String> {
    batches.last().map(|b| b.cursor.clone())
}

/// Starts a harness or skips the test.
#[macro_export]
macro_rules! harness {
    ($profile:expr) => {
        match common::Harness::start($profile).await {
            Some(h) => h,
            None => return,
        }
    };
}
