//! Runs the shared adapter conformance suite (`offtray-testkit`) against the
//! Gmail adapter on the in-process fake Gmail API. Each case gets its own
//! fake (fresh account, ephemeral port). The control surface maps
//! Message-ID-addressed operations onto the fake's control API.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::capabilities::ProviderCapabilities;
use offtray_contracts::provider::MutableFlag;
use offtray_provider_gmail::gmail_capabilities;
use offtray_testkit::conformance::{
    ConformanceControl, ConformanceFixture, ConformanceHarness, ConformanceSubject, Features,
    FixtureMailbox, HarnessError, RawFidelity, SentEnvelope, StallOperation, StallRelease,
};
use offtray_testkit_gmail::{
    DeliverOptions, FakeGmail, FakeOptions, Fault, FaultAction, FaultId, FaultMatch, Route,
    SendAsEntry,
};

struct GmailHarness;

struct Control {
    fake: Arc<FakeGmail>,
}

struct Release {
    fake: Arc<FakeGmail>,
    faults: Vec<FaultId>,
}

impl StallRelease for Release {
    fn release(self: Box<Self>) {
        for f in self.faults {
            self.fake.remove_fault(f);
        }
    }
}

impl Control {
    fn ids(&self, message_id: &str) -> Result<Vec<String>, HarnessError> {
        let ids = self.fake.find_by_message_id(message_id);
        if ids.is_empty() {
            return Err(HarnessError::new("no such message"));
        }
        Ok(ids)
    }
}

fn flag_labels(flags: &[MutableFlag], adding: bool) -> (Vec<&'static str>, Vec<&'static str>) {
    let mut add = Vec::new();
    let mut remove = Vec::new();
    for f in flags {
        match (f, adding) {
            (MutableFlag::Seen, true) => remove.push("UNREAD"),
            (MutableFlag::Seen, false) => add.push("UNREAD"),
            (MutableFlag::Flagged, true) => add.push("STARRED"),
            (MutableFlag::Flagged, false) => remove.push("STARRED"),
        }
    }
    (add, remove)
}

#[async_trait]
impl ConformanceControl for Control {
    async fn deliver(&self, raw: Bytes) -> Result<(), HarnessError> {
        self.fake.deliver(raw, &DeliverOptions::default());
        Ok(())
    }

    async fn set_flags_externally(
        &self,
        message_id: &str,
        add: &[MutableFlag],
        remove: &[MutableFlag],
    ) -> Result<(), HarnessError> {
        for id in self.ids(message_id)? {
            let (a1, r1) = flag_labels(add, true);
            let (a2, r2) = flag_labels(remove, false);
            let a: Vec<&str> = a1.into_iter().chain(a2).collect();
            let r: Vec<&str> = r1.into_iter().chain(r2).collect();
            self.fake
                .set_labels(&id, &a, &r)
                .map_err(HarnessError::new)?;
        }
        Ok(())
    }

    async fn remove_externally(&self, message_id: &str) -> Result<(), HarnessError> {
        for id in self.ids(message_id)? {
            self.fake.delete_message(&id);
        }
        Ok(())
    }

    async fn expire_cursor(&self) -> Result<(), HarnessError> {
        self.fake.expire_history();
        Ok(())
    }

    async fn stall(
        &self,
        operation: StallOperation,
    ) -> Result<Box<dyn StallRelease>, HarnessError> {
        let matchers = match operation {
            StallOperation::FetchRaw => vec![FaultMatch::get_format("raw")],
            StallOperation::ListMailboxes => vec![FaultMatch::route(Route::LabelsList)],
            StallOperation::Mutate => vec![
                FaultMatch::route(Route::MessagesModify),
                FaultMatch::route(Route::MessagesBatchModify),
            ],
        };
        let faults = matchers
            .into_iter()
            .map(|m| self.fake.inject(Fault::new(m, FaultAction::Stall)))
            .collect();
        Ok(Box::new(Release {
            fake: Arc::clone(&self.fake),
            faults,
        }))
    }

    async fn sent_envelopes(&self) -> Result<Vec<SentEnvelope>, HarnessError> {
        Ok(self
            .fake
            .sent()
            .into_iter()
            .map(|s| SentEnvelope {
                message_id: s.message_id.unwrap_or_default(),
                to: s.to,
            })
            .collect())
    }

    async fn dispose(&self) {
        self.fake.clear_faults();
        common::assert_no_delete(&self.fake);
    }
}

#[async_trait]
impl ConformanceHarness for GmailHarness {
    fn name(&self) -> &'static str {
        "gmail_fake"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        gmail_capabilities()
    }

    fn features(&self) -> Features {
        Features {
            expire_cursor: true,
            reset_inbox: false,
            stall: true,
            sent_envelopes: true,
            unconfirmed_identity: true,
            push_reports_connect: false,
        }
    }

    fn raw_fidelity(&self) -> RawFidelity {
        RawFidelity::Exact
    }

    async fn create_adapter(
        &self,
        fixture: &ConformanceFixture,
    ) -> Result<ConformanceSubject, HarnessError> {
        let fake = FakeGmail::start(FakeOptions::plain(&fixture.owner.address))
            .await
            .map_err(HarnessError::new)?;
        fake.register_client(common::CLIENT_ID, Some(common::CLIENT_SECRET));
        fake.create_label(&fixture.user_mailbox_name);
        for m in &fixture.messages {
            let mut labels: Vec<String> = match m.mailbox {
                FixtureMailbox::Inbox => vec!["INBOX".to_owned()],
                FixtureMailbox::Archive => Vec::new(),
                FixtureMailbox::Sent => vec!["SENT".to_owned()],
            };
            if !m.seen {
                labels.push("UNREAD".to_owned());
            }
            if m.flagged {
                labels.push("STARRED".to_owned());
            }
            fake.deliver(
                m.raw.clone(),
                &DeliverOptions {
                    labels,
                    internal_date: Some(m.received_at.as_millis()),
                },
            );
        }
        fake.add_send_as(SendAsEntry {
            send_as_email: fixture.unconfirmed_identity.address.clone(),
            display_name: fixture
                .unconfirmed_identity
                .name
                .clone()
                .unwrap_or_default(),
            is_primary: false,
            is_default: false,
            verification_status: Some("pending".to_owned()),
        });
        let mut runtime = common::runtime(&fake);
        runtime.max_concurrency = 4;
        // The fixture owner differs from the common helper's account.
        let tokens = fake.issue_tokens(common::CLIENT_ID);
        let account = common::account_with_owner(&fake, runtime, &fixture.owner.address, &tokens);
        Ok(ConformanceSubject {
            adapter: account,
            control: Arc::new(Control {
                fake: Arc::new(fake),
            }),
        })
    }
}

offtray_testkit::conformance_main!(GmailHarness);
