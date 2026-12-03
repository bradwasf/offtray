//! Runs the shared adapter conformance suite (`offtray-testkit`) against the
//! Microsoft Graph adapter on the in-process fake Graph. Each case gets its
//! own fake (fresh mailbox, ephemeral port). The control surface maps
//! Message-ID-addressed operations onto the fake's control API.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::capabilities::ProviderCapabilities;
use offtray_contracts::provider::{MutableFlag, ProviderAdapter};
use offtray_provider_graph::graph_capabilities;
use offtray_testkit::conformance::{
    ConformanceControl, ConformanceFixture, ConformanceHarness, ConformanceSubject, Features,
    FixtureMailbox, HarnessError, RawFidelity, SentEnvelope, StallOperation, StallRelease,
};
use offtray_testkit_graph::{
    DeliverOptions, FakeGraph, FakeOptions, Fault, FaultAction, FaultId, FaultMatch, FlagStatus,
    Route,
};

struct GraphHarness;

struct Control {
    fake: Arc<FakeGraph>,
}

struct Release {
    fake: Arc<FakeGraph>,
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

fn wanted(flag: MutableFlag, add: &[MutableFlag], remove: &[MutableFlag]) -> Option<bool> {
    if add.contains(&flag) {
        Some(true)
    } else if remove.contains(&flag) {
        Some(false)
    } else {
        None
    }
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
        let seen = wanted(MutableFlag::Seen, add, remove);
        let flag = wanted(MutableFlag::Flagged, add, remove).map(|f| {
            if f {
                FlagStatus::Flagged
            } else {
                FlagStatus::NotFlagged
            }
        });
        for id in self.ids(message_id)? {
            self.fake.set_flags(&id, seen, flag);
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
        self.fake.expire_delta_tokens();
        Ok(())
    }

    async fn stall(
        &self,
        operation: StallOperation,
    ) -> Result<Box<dyn StallRelease>, HarnessError> {
        let routes = match operation {
            StallOperation::FetchRaw => vec![Route::MessageValue],
            StallOperation::ListMailboxes => vec![Route::FoldersDelta],
            StallOperation::Mutate => {
                vec![Route::MessagePatch, Route::MessageMove, Route::MessageCopy]
            }
        };
        let faults = routes
            .into_iter()
            .map(|r| {
                self.fake
                    .inject(Fault::new(FaultMatch::route(r), FaultAction::Stall))
            })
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
        common::assert_never_deletes_mail(&self.fake);
        common::assert_immutable_ids(&self.fake);
    }
}

#[async_trait]
impl ConformanceHarness for GraphHarness {
    fn name(&self) -> &'static str {
        "graph_fake"
    }

    fn capabilities(&self) -> ProviderCapabilities {
        graph_capabilities(true)
    }

    fn features(&self) -> Features {
        Features {
            expire_cursor: true,
            reset_inbox: false,
            stall: true,
            sent_envelopes: true,
            // One identity: the mailbox address.
            unconfirmed_identity: false,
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
        let fake = common::fake_with(FakeOptions::plain(&fixture.owner.address)).await;
        fake.create_folder(&fixture.user_mailbox_name);
        for m in &fixture.messages {
            let folder = match m.mailbox {
                FixtureMailbox::Inbox => "inbox",
                FixtureMailbox::Archive => "archive",
                FixtureMailbox::Sent => "sentitems",
            };
            fake.deliver(
                m.raw.clone(),
                &DeliverOptions {
                    folder: folder.to_owned(),
                    received_ms: Some(m.received_at.as_millis()),
                    is_read: m.seen,
                    flagged: m.flagged,
                },
            );
        }
        let mut runtime = common::runtime(&fake);
        runtime.max_concurrency = 4;
        let account = common::account_for(&fake, runtime, None, &fixture.owner.address);
        let adapter: Arc<dyn ProviderAdapter> = account.adapter;
        Ok(ConformanceSubject {
            adapter,
            control: Arc::new(Control {
                fake: Arc::new(fake),
            }),
        })
    }
}

offtray_testkit::conformance_main!(GraphHarness);
