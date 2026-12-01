//! Runs the shared adapter conformance suite (`offtray-testkit`) against the
//! IMAP/SMTP adapter on the fake IMAP server and SMTP sink, for a
//! full-featured and a minimal (`IMAP4rev1` + `AUTH=PLAIN`) server profile.
//! Each case gets fresh servers; one fake-server process serves the run.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::too_many_lines
)]

mod common;

use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ServerEndpoint, TransportSecurity,
};
use offtray_contracts::provider::{MutableFlag, ProviderAdapter, SecretJson, SystemClock};
use offtray_provider_imap::endpoint::Resolver;
use offtray_provider_imap::{
    Backoff, ImapSmtpConfig, ImapSmtpProviderFactory, RuntimeOptions, unknown_capabilities,
};
use offtray_testkit::conformance::{
    ConformanceControl, ConformanceFixture, ConformanceHarness, ConformanceSubject, Features,
    FixtureMailbox, HarnessError, SentEnvelope, StallOperation, StallRelease, run_main,
};
use offtray_testkit_protocols::{
    FakeServers, Fault, FaultAction, FlagMode, IMAP_HOST, ImapServer, ImapStartRequest, Pki,
    PkiRequest, SMTP_HOST, SmtpServer, SmtpStartRequest, TlsSpec, User, skip_requested,
};
use tokio::sync::OnceCell;

const PASSWORD: &str = "conformance-app-password";

fn herr(e: impl std::fmt::Display) -> HarnessError {
    HarnessError::new(e.to_string())
}

/// Message-ID header value of a raw message (first header block only).
fn message_id(raw: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(raw);
    let head = text.split("\r\n\r\n").next().unwrap_or("");
    head.lines().find_map(|l| {
        let (name, value) = l.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("message-id")
            .then(|| value.trim().to_owned())
    })
}

struct Shared {
    fakes: FakeServers,
    pki: Pki,
}

struct ImapHarness {
    name: &'static str,
    capabilities: Option<Vec<&'static str>>,
    shared: OnceCell<Arc<Shared>>,
}

impl ImapHarness {
    fn full() -> Self {
        Self {
            name: "imap_full",
            capabilities: None,
            shared: OnceCell::new(),
        }
    }

    fn minimal() -> Self {
        Self {
            name: "imap_minimal",
            capabilities: Some(vec!["IMAP4rev1", "AUTH=PLAIN"]),
            shared: OnceCell::new(),
        }
    }

    async fn shared(&self) -> Result<Arc<Shared>, HarnessError> {
        self.shared
            .get_or_try_init(|| async {
                let fakes = FakeServers::spawn().await.map_err(herr)?;
                let pki = fakes.pki_create(&PkiRequest::new()).await.map_err(herr)?;
                Ok(Arc::new(Shared { fakes, pki }))
            })
            .await
            .cloned()
    }
}

struct Control {
    shared: Arc<Shared>,
    imap: ImapServer,
    smtp: SmtpServer,
}

impl Control {
    /// `(folder, uid)` of every copy of the message.
    async fn locate(&self, id: &str) -> Result<Vec<(String, u32)>, HarnessError> {
        let fakes = &self.shared.fakes;
        let mut found = Vec::new();
        for folder in fakes.imap_folders(&self.imap).await.map_err(herr)? {
            if !folder.selectable {
                continue;
            }
            let messages = fakes
                .imap_messages(&self.imap, &folder.path, true)
                .await
                .map_err(herr)?;
            for m in messages.messages {
                if message_id(&m.raw().unwrap_or_default()).as_deref() == Some(id) {
                    found.push((folder.path.clone(), m.uid));
                }
            }
        }
        Ok(found)
    }
}

fn flag_names(flags: &[MutableFlag]) -> Vec<&'static str> {
    flags
        .iter()
        .map(|f| match f {
            MutableFlag::Seen => "\\Seen",
            MutableFlag::Flagged => "\\Flagged",
        })
        .collect()
}

struct Release {
    shared: Arc<Shared>,
    imap: ImapServer,
    fault: String,
}

impl StallRelease for Release {
    fn release(self: Box<Self>) {
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                let _ = self
                    .shared
                    .fakes
                    .imap_remove_fault(&self.imap, &self.fault)
                    .await;
            });
        }
    }
}

#[async_trait]
impl ConformanceControl for Control {
    async fn deliver(&self, raw: Bytes) -> Result<(), HarnessError> {
        self.shared
            .fakes
            .imap_add_message(&self.imap, "INBOX", &raw, &[], None)
            .await
            .map_err(herr)?;
        Ok(())
    }

    async fn set_flags_externally(
        &self,
        message_id: &str,
        add: &[MutableFlag],
        remove: &[MutableFlag],
    ) -> Result<(), HarnessError> {
        let copies = self.locate(message_id).await?;
        if copies.is_empty() {
            return Err(HarnessError::new("no such message"));
        }
        for (folder, uid) in copies {
            if !add.is_empty() {
                self.shared
                    .fakes
                    .imap_set_flags(&self.imap, &folder, uid, &flag_names(add), FlagMode::Add)
                    .await
                    .map_err(herr)?;
            }
            if !remove.is_empty() {
                self.shared
                    .fakes
                    .imap_set_flags(
                        &self.imap,
                        &folder,
                        uid,
                        &flag_names(remove),
                        FlagMode::Remove,
                    )
                    .await
                    .map_err(herr)?;
            }
        }
        Ok(())
    }

    async fn remove_externally(&self, message_id: &str) -> Result<(), HarnessError> {
        let copies = self.locate(message_id).await?;
        if copies.is_empty() {
            return Err(HarnessError::new("no such message"));
        }
        for (folder, uid) in copies {
            self.shared
                .fakes
                .imap_remove_message(&self.imap, &folder, uid)
                .await
                .map_err(herr)?;
        }
        Ok(())
    }

    async fn reset_inbox(&self) -> Result<(), HarnessError> {
        self.shared
            .fakes
            .imap_bump_uid_validity(&self.imap, "INBOX")
            .await
            .map_err(herr)?;
        Ok(())
    }

    async fn stall(
        &self,
        operation: StallOperation,
    ) -> Result<Box<dyn StallRelease>, HarnessError> {
        let delay = FaultAction::Delay { ms: 30_000 };
        let fault = match operation {
            StallOperation::FetchRaw => Fault::new("UID FETCH", delay).args_contains("BODY.PEEK[]"),
            StallOperation::ListMailboxes => Fault::new("LIST", delay),
            // Every mutation starts by selecting its folder read-write.
            StallOperation::Mutate => Fault::new("SELECT", delay),
        };
        let id = self
            .shared
            .fakes
            .imap_inject_fault(&self.imap, &fault)
            .await
            .map_err(herr)?;
        Ok(Box::new(Release {
            shared: Arc::clone(&self.shared),
            imap: self.imap.clone(),
            fault: id,
        }))
    }

    async fn sent_envelopes(&self) -> Result<Vec<SentEnvelope>, HarnessError> {
        let messages = self
            .shared
            .fakes
            .smtp_messages(&self.smtp, false)
            .await
            .map_err(herr)?;
        Ok(messages
            .into_iter()
            .map(|m| SentEnvelope {
                message_id: message_id(&m.raw()).unwrap_or_default(),
                to: m.rcpt_to,
            })
            .collect())
    }

    async fn dispose(&self) {
        let _ = self.shared.fakes.imap_stop(&self.imap).await;
        let _ = self.shared.fakes.smtp_stop(&self.smtp).await;
    }
}

#[async_trait]
impl ConformanceHarness for ImapHarness {
    fn name(&self) -> &str {
        self.name
    }

    fn capabilities(&self) -> ProviderCapabilities {
        if self.capabilities.is_some() {
            // IMAP4rev1 + AUTH=PLAIN: folders are found by name, but without
            // MOVE or UIDPLUS nothing can be moved or copied safely.
            return ProviderCapabilities {
                star: true,
                ..unknown_capabilities(false)
            };
        }
        ProviderCapabilities {
            mailbox_model: MailboxModel::Folders,
            native_threads: false,
            archive: true,
            trash: true,
            spam: true,
            r#move: true,
            copy: true,
            star: true,
            server_drafts: true,
            server_search: false,
            push: true,
            automatic_sent_copy: false,
            create_mailbox: false,
            send_as: false,
            incremental_sync: IncrementalSync::Condstore,
        }
    }

    fn features(&self) -> Features {
        Features {
            // IMAP has no account-wide cursor to expire; per-folder UIDVALIDITY
            // changes are covered by `reset_inbox`.
            expire_cursor: false,
            reset_inbox: true,
            stall: true,
            sent_envelopes: true,
            // One identity per IMAP/SMTP account.
            unconfirmed_identity: false,
            push_reports_connect: true,
        }
    }

    async fn create_adapter(
        &self,
        fixture: &ConformanceFixture,
    ) -> Result<ConformanceSubject, HarnessError> {
        let shared = self.shared().await?;
        let fakes = &shared.fakes;
        let owner = fixture.owner.address.clone();
        let users = vec![User::new(&owner, PASSWORD)];
        let mut request =
            ImapStartRequest::new(TlsSpec::implicit(&shared.pki)).users(users.clone());
        if let Some(caps) = &self.capabilities {
            request = request.capabilities(caps);
        }
        let imap = fakes.imap_start(&request).await.map_err(herr)?;
        fakes
            .imap_create_folder(&imap, &fixture.user_mailbox_name, None, true)
            .await
            .map_err(herr)?;
        for m in &fixture.messages {
            let folder = match m.mailbox {
                FixtureMailbox::Inbox => "INBOX",
                FixtureMailbox::Archive => "Archive",
                FixtureMailbox::Sent => "Sent",
            };
            let mut flags = Vec::new();
            if m.seen {
                flags.push("\\Seen");
            }
            if m.flagged {
                flags.push("\\Flagged");
            }
            fakes
                .imap_add_message(
                    &imap,
                    folder,
                    &m.raw,
                    &flags,
                    Some(m.received_at.as_millis()),
                )
                .await
                .map_err(herr)?;
        }
        let smtp = fakes
            .smtp_start(&SmtpStartRequest::new(TlsSpec::implicit(&shared.pki)).users(users))
            .await
            .map_err(herr)?;
        let config = ImapSmtpConfig {
            version: ImapSmtpConfig::VERSION,
            imap: ServerEndpoint {
                host: IMAP_HOST.to_owned(),
                port: imap.port,
                security: TransportSecurity::Tls,
            },
            smtp: ServerEndpoint {
                host: SMTP_HOST.to_owned(),
                port: smtp.port,
                security: TransportSecurity::Tls,
            },
            username: owner.clone(),
            smtp_username: None,
            imap_username_form: None,
            email_address: owner,
            display_name: fixture.owner.name.clone().unwrap_or_default(),
            preset_id: Some("custom".to_owned()),
            allow_private_network: true,
            extra_ca_pem: Some(shared.pki.ca_cert_pem.clone()),
        };
        let factory = ImapSmtpProviderFactory::with_runtime(RuntimeOptions {
            resolver: Arc::new(common::TestResolver::default()) as Arc<dyn Resolver>,
            timeouts: common::fast_timeouts(),
            idle_keepalive: Duration::from_mins(25),
            reconnect_backoff: Backoff {
                initial: Duration::from_millis(20),
                max: Duration::from_millis(100),
            },
            flag_poll_limit: 500,
            assume_automatic_sent_copy: false,
        });
        let adapter = factory
            .build_adapter(&offtray_contracts::provider::AdapterContext {
                account_alias: "conformance".to_owned(),
                config: serde_json::to_value(&config).map_err(herr)?,
                credentials: SecretJson::new(serde_json::json!({ "password": PASSWORD })),
                credential_sink: Arc::new(Sink),
                state: Arc::new(State),
                clock: Arc::new(SystemClock),
            })
            .map_err(HarnessError::from)?;
        Ok(ConformanceSubject {
            adapter: Arc::new(adapter) as Arc<dyn ProviderAdapter>,
            control: Arc::new(Control {
                shared: Arc::clone(&shared),
                imap,
                smtp,
            }),
        })
    }
}

#[derive(Debug)]
struct Sink;
#[async_trait]
impl offtray_contracts::provider::CredentialSink for Sink {
    async fn save(&self, _: SecretJson) -> Result<(), offtray_contracts::provider::ProviderError> {
        Ok(())
    }
}

#[derive(Debug)]
struct State;
#[async_trait]
impl offtray_contracts::provider::AdapterStateStore for State {
    async fn load(&self) -> Result<Option<String>, offtray_contracts::provider::ProviderError> {
        Ok(None)
    }
    async fn save(&self, _: String) -> Result<(), offtray_contracts::provider::ProviderError> {
        Ok(())
    }
}

fn main() -> ExitCode {
    if skip_requested() {
        println!("SKIPPED conformance: OFFTRAY_SKIP_PROTOCOL_TESTS=1 (protocol fakes not started)");
        return ExitCode::SUCCESS;
    }
    run_main(&[
        Arc::new(ImapHarness::full()) as Arc<dyn ConformanceHarness>,
        Arc::new(ImapHarness::minimal()),
    ])
}
