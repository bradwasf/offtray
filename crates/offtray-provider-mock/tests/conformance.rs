//! Runs the adapter conformance suite against the mock provider in the
//! labels model, the folders model, and a folders account without Archive
//! and Junk folders. Each case is its own test (`<harness>::<case>`).

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::capabilities::{IncrementalSync, MailboxModel, ProviderCapabilities};
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{MutableFlag, ProviderIdentity, ProviderMessageFlags};
use offtray_provider_mock::{
    CustomDataset, CustomMessage, DatasetSpec, DeliverOptions, Flag, Location, MockMailServer,
    MockProvider, MockTime, Operation, StallGuard, SystemFolder,
};
use offtray_testkit::conformance::{
    ConformanceControl, ConformanceFixture, ConformanceHarness, ConformanceSubject, Features,
    FixtureMailbox, HarnessError, SentEnvelope, StallOperation, StallRelease,
};

struct MockHarness {
    name: &'static str,
    model: MailboxModel,
    omit: &'static [SystemFolder],
}

struct Control(Arc<MockMailServer>);

struct Release(StallGuard);

impl StallRelease for Release {
    fn release(self: Box<Self>) {
        self.0.release();
    }
}

fn flags(list: &[MutableFlag]) -> Vec<Flag> {
    list.iter().copied().map(Flag::from).collect()
}

#[async_trait]
impl ConformanceControl for Control {
    async fn deliver(&self, raw: Bytes) -> Result<(), HarnessError> {
        self.0.deliver(raw, &DeliverOptions::default())?;
        Ok(())
    }

    async fn set_flags_externally(
        &self,
        message_id: &str,
        add: &[MutableFlag],
        remove: &[MutableFlag],
    ) -> Result<(), HarnessError> {
        let keys = self.0.find_keys_by_message_id(message_id);
        if keys.is_empty() {
            return Err(HarnessError::new("no such message"));
        }
        self.0
            .set_flags_externally(&keys, &flags(add), &flags(remove));
        Ok(())
    }

    async fn remove_externally(&self, message_id: &str) -> Result<(), HarnessError> {
        let keys = self.0.find_keys_by_message_id(message_id);
        if self.0.expunge(&keys) == 0 {
            return Err(HarnessError::new("no such message"));
        }
        Ok(())
    }

    async fn expire_cursor(&self) -> Result<(), HarnessError> {
        self.0.expire_cursors();
        Ok(())
    }

    async fn reset_inbox(&self) -> Result<(), HarnessError> {
        let inbox = self
            .0
            .role_key(MailboxRole::Inbox)
            .ok_or_else(|| HarnessError::new("no inbox"))?;
        self.0.reset_mailbox(&inbox)?;
        Ok(())
    }

    async fn stall(
        &self,
        operation: StallOperation,
    ) -> Result<Box<dyn StallRelease>, HarnessError> {
        let op = match operation {
            StallOperation::FetchRaw => Operation::FetchRaw,
            StallOperation::ListMailboxes => Operation::ListMailboxes,
            StallOperation::Mutate => Operation::Mutate,
        };
        Ok(Box::new(Release(self.0.failures().stall(op))))
    }

    async fn sent_envelopes(&self) -> Result<Vec<SentEnvelope>, HarnessError> {
        Ok(self
            .0
            .sent_log()
            .into_iter()
            .map(|s| SentEnvelope {
                message_id: s.message_id,
                to: s.envelope_to,
            })
            .collect())
    }
}

fn dataset(fixture: &ConformanceFixture) -> CustomDataset {
    CustomDataset {
        owner: fixture.owner.clone(),
        identities: vec![
            ProviderIdentity {
                key: "primary".into(),
                name: fixture.confirmed_identity.name.clone().unwrap_or_default(),
                address: fixture.confirmed_identity.address.clone(),
                is_default: true,
                provider_confirmed: true,
            },
            ProviderIdentity {
                key: "unconfirmed".into(),
                name: fixture
                    .unconfirmed_identity
                    .name
                    .clone()
                    .unwrap_or_default(),
                address: fixture.unconfirmed_identity.address.clone(),
                is_default: false,
                provider_confirmed: false,
            },
        ],
        user_mailboxes: vec![fixture.user_mailbox_name.clone()],
        messages: fixture
            .messages
            .iter()
            .map(|m| CustomMessage {
                raw: m.raw.clone(),
                location: match m.mailbox {
                    FixtureMailbox::Inbox => Location::Inbox,
                    FixtureMailbox::Archive => Location::Archive,
                    FixtureMailbox::Sent => Location::Sent,
                },
                labels: Vec::new(),
                flags: ProviderMessageFlags {
                    seen: m.seen,
                    flagged: m.flagged,
                    ..ProviderMessageFlags::default()
                },
                received_at: m.received_at,
            })
            .collect(),
    }
}

#[async_trait]
impl ConformanceHarness for MockHarness {
    fn name(&self) -> &str {
        self.name
    }

    fn capabilities(&self) -> ProviderCapabilities {
        let labels = self.model == MailboxModel::Labels;
        ProviderCapabilities {
            mailbox_model: self.model,
            native_threads: labels,
            archive: !self.omit.contains(&SystemFolder::Archive),
            trash: true,
            spam: !self.omit.contains(&SystemFolder::Junk),
            r#move: true,
            copy: !labels,
            star: true,
            server_drafts: true,
            server_search: false,
            push: true,
            automatic_sent_copy: labels,
            create_mailbox: false,
            send_as: true,
            incremental_sync: if labels {
                IncrementalSync::History
            } else {
                IncrementalSync::UidPoll
            },
        }
    }

    fn features(&self) -> Features {
        Features {
            expire_cursor: true,
            reset_inbox: self.model == MailboxModel::Folders,
            stall: true,
            sent_envelopes: true,
            unconfirmed_identity: true,
            push_reports_connect: false,
        }
    }

    async fn create_adapter(
        &self,
        fixture: &ConformanceFixture,
    ) -> Result<ConformanceSubject, HarnessError> {
        let server = MockMailServer::builder()
            .dataset(DatasetSpec::Custom(Arc::new(dataset(fixture))))
            .model(self.model)
            .omit_mailboxes(self.omit)
            .time(MockTime::virtual_at(fixture.now))
            .build()?;
        Ok(ConformanceSubject {
            adapter: Arc::new(MockProvider::new(Arc::clone(&server))),
            control: Arc::new(Control(server)),
        })
    }
}

offtray_testkit::conformance_main!(
    MockHarness {
        name: "mock_labels",
        model: MailboxModel::Labels,
        omit: &[],
    },
    MockHarness {
        name: "mock_folders",
        model: MailboxModel::Folders,
        omit: &[],
    },
    MockHarness {
        name: "mock_folders_no_archive_junk",
        model: MailboxModel::Folders,
        omit: &[SystemFolder::Archive, SystemFolder::Junk],
    },
);
