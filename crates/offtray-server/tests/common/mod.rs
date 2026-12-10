//! Shared test harness: a real server on a loopback socket with real
//! encrypted storage, the real security crate and an engine double; a raw
//! HTTP/1.1 client that controls every header byte; an SSE reader; seeding.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::missing_panics_doc,
    clippy::too_many_lines
)]

pub mod engine;
pub mod http;
pub mod push;
pub mod routes;

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::api::{ServerMode, UpdateHostConfig};
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind,
};
use offtray_contracts::domain::{
    AttachmentPreview, DraftKind, EmailAddress, MailboxKind, MailboxRole,
};
use offtray_contracts::provider::{
    Clock, ProviderIdentity, ProviderMailbox, ProviderMessage, ProviderMessageFlags,
    ProviderMessageHeaders,
};
use offtray_contracts::{
    AccountId, AttachmentId, ConversationId, DraftId, Instant, MailboxId, MessageId,
};
use offtray_security::bootstrap::BootstrapSecret;
use offtray_security::clock::ManualClock;
use offtray_security::rate_limit::{AuthRateLimiter, RateLimit};
use offtray_server::startup::{Running, Setup};
use offtray_server::state::{AppState, Limits, WebRoot};
use offtray_storage::repos::accounts::NewAccount;
use offtray_storage::repos::drafts::NewDraft;
use offtray_storage::repos::messages::{AttachmentInput, UpsertOptions};
use offtray_storage::{Key256, OpenOptions, Store, StoreKeys};
use tempfile::TempDir;
use tokio_util::sync::CancellationToken;

pub use self::engine::FakeEngine;
pub use self::http::Client;

/// The bootstrap secret of desktop-host test servers (synthetic).
pub const BOOTSTRAP: &str = "test-bootstrap-secret-0123456789abcdefghijklmnopqrstuvwxyz";
/// A registered HTTPS origin used to simulate access through a proxy.
pub const REMOTE_HOST: &str = "mail.example.test";
pub const REMOTE_ORIGIN: &str = "https://mail.example.test";

/// What a test server looks like.
#[derive(Debug, Clone)]
pub struct Options {
    pub mode: ServerMode,
    /// The production rate limits instead of generous ones.
    pub real_limits: bool,
    /// Register [`REMOTE_ORIGIN`] with relying-party ID [`REMOTE_HOST`].
    pub remote_origin: bool,
    pub web_root: WebRoot,
    /// Serve HTTPS with this `(chain PEM, key PEM)`.
    pub tls: Option<(String, String)>,
    /// Origins to register (overrides `remote_origin`).
    pub origins: Option<UpdateHostConfig>,
    /// Trusted reverse proxies (rate-limit keys only).
    pub trusted_proxies: offtray_security::guards::TrustedProxies,
    /// Connection limits.
    pub serve: offtray_server::http::server::ServeOptions,
    /// Run the REAL engine over these provider factories (an in-memory
    /// secret store) instead of the engine double.
    pub real_engine: Option<Vec<Arc<dyn offtray_contracts::provider::ProviderFactory>>>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            mode: ServerMode::Headless,
            real_limits: false,
            remote_origin: false,
            web_root: WebRoot::Embedded,
            tls: None,
            origins: None,
            trusted_proxies: offtray_security::guards::TrustedProxies::none(),
            serve: offtray_server::http::server::ServeOptions::default(),
            real_engine: None,
        }
    }
}

/// Ids of the seeded data.
#[derive(Debug, Clone)]
pub struct Seed {
    pub account_a: AccountId,
    pub account_b: AccountId,
    pub inbox_a: MailboxId,
    pub inbox_b: MailboxId,
    pub conv_a: ConversationId,
    pub msg_a: MessageId,
    pub msg_b: MessageId,
    /// Attachments of `msg_a`: pdf, png, svg (declared image), html (declared text), exe.
    pub att_pdf: AttachmentId,
    pub att_png: AttachmentId,
    pub att_svg: AttachmentId,
    pub att_html: AttachmentId,
    pub att_exe: AttachmentId,
    /// An attachment of `msg_b` (another account).
    pub att_b: AttachmentId,
    pub draft_a: DraftId,
}

/// A running test server.
pub struct TestServer {
    pub addr: SocketAddr,
    pub port: u16,
    pub state: Arc<AppState>,
    pub clock: Arc<ManualClock>,
    pub engine: Arc<FakeEngine>,
    pub store: Store,
    pub seed: Seed,
    pub dir: TempDir,
    running: Option<Running>,
}

impl std::fmt::Debug for TestServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TestServer")
            .field("addr", &self.addr)
            .finish_non_exhaustive()
    }
}

fn generous_limits(clock: &Arc<dyn Clock>) -> Limits {
    let auth = AuthRateLimiter::new(
        |_| {
            (
                RateLimit::new(100_000, Duration::from_millis(1)),
                RateLimit::new(100_000, Duration::from_millis(1)),
            )
        },
        1_000,
        clock,
    )
    .unwrap();
    Limits::with_auth(auth, clock).unwrap()
}

pub fn random_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    offtray_security::tokens::fill_random(&mut k).unwrap();
    k
}

impl TestServer {
    pub async fn start() -> Self {
        Self::with(Options::default()).await
    }

    pub async fn with(opts: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path().join("data");
        let clock = Arc::new(ManualClock::at_test_epoch());
        let dyn_clock: Arc<dyn Clock> = clock.clone();
        let keys = StoreKeys::new(
            Key256::from_bytes(&random_key()).unwrap(),
            Key256::from_bytes(&random_key()).unwrap(),
        )
        .unwrap();
        let store = Store::open(OpenOptions::new(&data_dir, keys).clock(Arc::clone(&dyn_clock)))
            .await
            .unwrap();
        let seed = seed(&store).await;
        let engine = Arc::new(FakeEngine::new(store.clone()));
        let composed: Arc<dyn offtray_engine::MailEngine> = match &opts.real_engine {
            Some(factories) => offtray_server::engine::compose_with_factories(
                store.clone(),
                Arc::new(offtray_security::secret_store::MemorySecretStore::new()),
                Arc::clone(&dyn_clock),
                factories.clone(),
            ),
            None => engine.clone(),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let limits = if opts.real_limits {
            None
        } else {
            Some(generous_limits(&dyn_clock))
        };
        let seed_origins = opts.origins.clone().or_else(|| {
            opts.remote_origin.then(|| UpdateHostConfig {
                origins: vec![REMOTE_ORIGIN.to_owned()],
                relying_party_id: Some(REMOTE_HOST.to_owned()),
            })
        });
        let tls = opts.tls.as_ref().map(|(chain, key)| {
            tokio_rustls::TlsAcceptor::from(
                offtray_tls::server_config(chain, key, &[b"http/1.1"]).unwrap(),
            )
        });
        let bootstrap = (opts.mode == ServerMode::DesktopHost)
            .then(|| BootstrapSecret::new(BOOTSTRAP).unwrap());
        let running = offtray_server::startup::start(Setup {
            mode: opts.mode,
            demo: false,
            store: store.clone(),
            engine: composed,
            clock: dyn_clock,
            user_handle: [7u8; 16],
            bootstrap,
            listener,
            tls,
            web_root: opts.web_root,
            seed_origins,
            serve: opts.serve,
            shutdown: CancellationToken::new(),
            limits,
            data_dir: None,
            trusted_proxies: opts.trusted_proxies.clone(),
        })
        .await
        .unwrap();
        Self {
            addr,
            port: addr.port(),
            state: Arc::clone(&running.state),
            clock,
            engine,
            store,
            seed,
            dir,
            running: Some(running),
        }
    }

    /// A client on the loopback origin.
    pub fn client(&self) -> Client {
        Client::loopback(self.addr)
    }

    /// A client that reaches the server as if through an HTTPS proxy for
    /// [`REMOTE_ORIGIN`] (plain HTTP on loopback, `Host` of the origin).
    pub fn remote_client(&self) -> Client {
        Client::new(self.addr, REMOTE_HOST, REMOTE_ORIGIN, true)
    }

    pub fn advance(&self, by: Duration) {
        self.clock.advance(by);
    }

    pub fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Mints an owner setup code (what the console prints).
    pub async fn setup_code(&self) -> String {
        self.state
            .auth
            .codes
            .mint_owner_setup()
            .await
            .unwrap()
            .code
            .expose()
            .to_owned()
    }

    /// Enrols `client` as the owner with a fresh setup code.
    pub async fn enroll_owner(&self, client: &mut Client) {
        let code = self.setup_code().await;
        let r = client.enroll(&code, "Test laptop").await;
        assert_eq!(r.status, 200, "{}", r.text());
    }

    /// A signed-in client on the loopback origin.
    pub async fn signed_in(&self) -> Client {
        let mut c = self.client();
        let enrolled = self.store.read(|rx| rx.owner().enrolled()).await.unwrap();
        if enrolled {
            let code = self.state.auth.codes.mint_pairing(None).await.unwrap();
            let r = c.enroll(code.code.expose(), "Paired").await;
            assert_eq!(r.status, 200, "{}", r.text());
        } else {
            self.enroll_owner(&mut c).await;
        }
        c
    }

    pub async fn stop(mut self) {
        if let Some(r) = self.running.take() {
            r.shutdown().await;
        }
    }
}

/* ------------------------------------------------------------------ seed */

fn caps(model: MailboxModel) -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: model,
        native_threads: model == MailboxModel::Labels,
        archive: true,
        trash: true,
        spam: true,
        r#move: true,
        copy: false,
        star: true,
        server_drafts: true,
        server_search: false,
        push: false,
        automatic_sent_copy: true,
        create_mailbox: false,
        send_as: true,
        incremental_sync: IncrementalSync::History,
    }
}

fn mailbox(key: &str, role: MailboxRole) -> ProviderMailbox {
    ProviderMailbox {
        key: key.to_owned(),
        kind: MailboxKind::Folder,
        role: Some(role),
        name: key.to_owned(),
        path: vec![key.to_owned()],
        parent_key: None,
        selectable: true,
    }
}

fn message(key: &str, from: &str, subject: &str) -> ProviderMessage {
    let t = Instant::from_millis(1_767_000_000_000).unwrap();
    ProviderMessage {
        key: key.to_owned(),
        thread_key: None,
        mailbox_keys: vec!["INBOX".to_owned()],
        flags: ProviderMessageFlags::default(),
        received_at: t,
        size_bytes: 1000,
        headers: ProviderMessageHeaders {
            message_id: Some(format!("<{key}@example.com>")),
            in_reply_to: None,
            references: Vec::new(),
            subject: subject.to_owned(),
            date: Some(t),
            from: vec![EmailAddress {
                name: Some("Synthetic Sender".to_owned()),
                address: from.to_owned(),
            }],
            to: vec![EmailAddress {
                name: None,
                address: "owner@example.com".to_owned(),
            }],
            cc: Vec::new(),
            bcc: Vec::new(),
            reply_to: Vec::new(),
            ..ProviderMessageHeaders::default()
        },
        snippet: Some("synthetic".to_owned()),
        has_attachments: Some(true),
    }
}

fn attachment(name: &str, mime: &str, preview: AttachmentPreview) -> AttachmentInput {
    AttachmentInput {
        filename: name.to_owned(),
        mime_type: mime.to_owned(),
        size_bytes: 16,
        inline: false,
        content_id: None,
        part_ref: "2".to_owned(),
        preview,
        blob_id: None,
    }
}

/// Two accounts (A: labels-like, B: folders-like) with one message each,
/// attachments of every preview class on A's message, and a draft in A.
pub async fn seed(store: &Store) -> Seed {
    store
        .transaction(|tx| {
            let mut ids = Vec::new();
            for (name, model, provider) in [
                ("alpha", MailboxModel::Labels, ProviderKind::Mock),
                ("beta", MailboxModel::Folders, ProviderKind::ImapSmtp),
            ] {
                let a = tx.accounts().create(NewAccount {
                    provider,
                    preset_id: None,
                    display_name: format!("Account {name}"),
                    email_address: format!("{name}@example.com"),
                    color_index: 0,
                    config: serde_json::json!({}),
                    capabilities: caps(model),
                })?;
                let inbox = tx
                    .mailboxes()
                    .upsert(&a.id, &mailbox("INBOX", MailboxRole::Inbox))?;
                tx.mailboxes()
                    .upsert(&a.id, &mailbox("Sent", MailboxRole::Sent))?;
                tx.accounts().set_identities(
                    &a.id,
                    &[ProviderIdentity {
                        key: format!("{name}@example.com"),
                        name: "Owner".to_owned(),
                        address: format!("{name}@example.com"),
                        is_default: true,
                        provider_confirmed: true,
                    }],
                )?;
                let m = tx.messages().upsert(
                    &a.id,
                    &message(
                        &format!("{name}-1"),
                        "sender@example.org",
                        "Synthetic subject",
                    ),
                    &UpsertOptions::default(),
                )?;
                ids.push((a.id, inbox, m.message_id, m.conversation_id));
            }
            let (a, inbox_a, msg_a, conv_a) = ids[0].clone();
            let (b, inbox_b, msg_b, _) = ids[1].clone();
            let metas = tx.messages().set_attachments(
                &msg_a,
                &[
                    attachment("report.pdf", "application/pdf", AttachmentPreview::Pdf),
                    attachment("photo.png", "image/png", AttachmentPreview::Image),
                    attachment("vector.svg", "image/svg+xml", AttachmentPreview::Image),
                    attachment("page.html", "text/html", AttachmentPreview::Text),
                    attachment(
                        "setup.exe",
                        "application/x-msdownload",
                        AttachmentPreview::None,
                    ),
                ],
                None,
            )?;
            let metas_b = tx.messages().set_attachments(
                &msg_b,
                &[attachment(
                    "other.pdf",
                    "application/pdf",
                    AttachmentPreview::Pdf,
                )],
                None,
            )?;
            let identity = tx.accounts().identities(&a)?[0].id.clone();
            let draft = tx
                .drafts()
                .create(NewDraft::new(a.clone(), DraftKind::New, identity))?;
            Ok::<_, offtray_storage::StorageError>(Seed {
                account_a: a,
                account_b: b,
                inbox_a,
                inbox_b,
                conv_a,
                msg_a,
                msg_b,
                att_pdf: metas[0].id.clone(),
                att_png: metas[1].id.clone(),
                att_svg: metas[2].id.clone(),
                att_html: metas[3].id.clone(),
                att_exe: metas[4].id.clone(),
                att_b: metas_b[0].id.clone(),
                draft_a: draft.id,
            })
        })
        .await
        .unwrap()
}
