//! What a provider crate implements to run the conformance suite: a
//! [`ConformanceHarness`] that creates isolated accounts seeded with the
//! [`ConformanceFixture`], and a provider-side [`ConformanceControl`]
//! addressed by RFC Message-ID, so the same suite runs against the mock, the
//! IMAP adapter on a fake IMAP server and the Gmail adapter on a fake API.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use bytes::Bytes;
use offtray_contracts::Instant;
use offtray_contracts::capabilities::ProviderCapabilities;
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::provider::{MutableFlag, ProviderAdapter, ProviderError};

use crate::mail::{Compose, compose};

/// Failure of harness or control code (not of the adapter under test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessError(pub String);

impl HarnessError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }

    /// The harness does not offer this optional control.
    pub fn unsupported(what: &str) -> Self {
        Self(format!("control {what} is not offered by this harness"))
    }
}

impl fmt::Display for HarnessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for HarnessError {}

impl From<ProviderError> for HarnessError {
    fn from(e: ProviderError) -> Self {
        Self(format!("provider error {:?}: {}", e.category, e.message))
    }
}

/// Mailbox (by role) a fixture message starts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FixtureMailbox {
    Inbox,
    Archive,
    Sent,
}

/// One message the harness must place in the fresh account before the
/// adapter connects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixtureMessage {
    /// Message-ID header of `raw`, with angle brackets. Unique in the fixture.
    pub message_id: String,
    pub raw: Bytes,
    pub mailbox: FixtureMailbox,
    pub seen: bool,
    pub flagged: bool,
    /// Provider receive time (INTERNALDATE).
    pub received_at: Instant,
}

/// The fixed starting state of every conformance account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConformanceFixture {
    pub now: Instant,
    pub owner: EmailAddress,
    /// 14 inbox messages (a three-message thread at 9-11, 11 unread, 12, 15,
    /// 18 and 21 unread, 15 flagged), six archived (2 flagged), three sent.
    pub messages: Vec<FixtureMessage>,
    /// User mailbox (label or folder) the harness must create, empty.
    pub user_mailbox_name: String,
    /// Identities to configure: `confirmed` is the default; `unconfirmed`
    /// exists when [`Features::unconfirmed_identity`] is set.
    pub confirmed_identity: EmailAddress,
    pub unconfirmed_identity: EmailAddress,
}

/// Optional control features; cases needing an absent one are skipped
/// with a visible reason.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(clippy::struct_excessive_bools)]
pub struct Features {
    pub expire_cursor: bool,
    pub reset_inbox: bool,
    pub stall: bool,
    pub sent_envelopes: bool,
    pub unconfirmed_identity: bool,
    /// The adapter reports `ChangeWait::Changed` once when its push channel
    /// has just been opened (IMAP IDLE), before it parks.
    pub push_reports_connect: bool,
}

/// How exactly `fetch_raw` must reproduce the fixture bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RawFidelity {
    /// Byte for byte.
    #[default]
    Exact,
    /// Same Message-ID header only (providers that re-encode).
    Headers,
}

/// Operations a harness can make hang.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StallOperation {
    FetchRaw,
    ListMailboxes,
    Mutate,
}

/// Envelope the provider accepted for delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentEnvelope {
    pub message_id: String,
    pub to: Vec<String>,
}

/// Releases a stall when dropped or released.
pub trait StallRelease: Send {
    fn release(self: Box<Self>);
}

/// Provider-side control surface, addressed by Message-ID header value
/// (angle brackets included).
#[async_trait]
pub trait ConformanceControl: Send + Sync {
    /// Deliver a new message into the inbox as an outside sender would.
    async fn deliver(&self, raw: Bytes) -> Result<(), HarnessError>;

    /// Change flags as another mail client would.
    async fn set_flags_externally(
        &self,
        message_id: &str,
        add: &[MutableFlag],
        remove: &[MutableFlag],
    ) -> Result<(), HarnessError>;

    /// Permanently delete every copy of the message, as another client would.
    async fn remove_externally(&self, message_id: &str) -> Result<(), HarnessError>;

    /// Invalidate every incremental cursor. Requires `features.expire_cursor`.
    async fn expire_cursor(&self) -> Result<(), HarnessError> {
        Err(HarnessError::unsupported("expire_cursor"))
    }

    /// Reset the inbox folder's identity (UIDVALIDITY change). Requires
    /// `features.reset_inbox` (folders model).
    async fn reset_inbox(&self) -> Result<(), HarnessError> {
        Err(HarnessError::unsupported("reset_inbox"))
    }

    /// Make calls of `operation` hang until released. Requires `features.stall`.
    async fn stall(
        &self,
        operation: StallOperation,
    ) -> Result<Box<dyn StallRelease>, HarnessError> {
        let _ = operation;
        Err(HarnessError::unsupported("stall"))
    }

    /// Envelopes the provider accepted. Requires `features.sent_envelopes`.
    async fn sent_envelopes(&self) -> Result<Vec<SentEnvelope>, HarnessError> {
        Err(HarnessError::unsupported("sent_envelopes"))
    }

    /// Tear the account down (after `disconnect`).
    async fn dispose(&self) {}
}

/// A fresh account and its adapter.
pub struct ConformanceSubject {
    pub adapter: Arc<dyn ProviderAdapter>,
    pub control: Arc<dyn ConformanceControl>,
}

impl fmt::Debug for ConformanceSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConformanceSubject")
            .field("adapter", &self.adapter)
            .finish_non_exhaustive()
    }
}

/// `2026-01-15T12:00:00Z`, the default fixture instant.
pub const DEFAULT_NOW: Instant = match Instant::from_millis(1_768_478_400_000) {
    Ok(i) => i,
    Err(_) => Instant::UNIX_EPOCH,
};

/// Implemented by each provider crate for each configuration it tests.
#[async_trait]
pub trait ConformanceHarness: Send + Sync {
    /// Suite name, the prefix of every case's test name (`mock_labels`).
    fn name(&self) -> &str;

    /// Capabilities the adapter must report after connecting.
    fn capabilities(&self) -> ProviderCapabilities;

    fn features(&self) -> Features {
        Features::default()
    }

    fn raw_fidelity(&self) -> RawFidelity {
        RawFidelity::Exact
    }

    /// Reference instant for the fixture.
    fn now(&self) -> Instant {
        DEFAULT_NOW
    }

    /// An isolated provider account seeded with `fixture`, and an adapter
    /// for it (not yet connected).
    async fn create_adapter(
        &self,
        fixture: &ConformanceFixture,
    ) -> Result<ConformanceSubject, HarnessError>;
}

/* ---------------------------------------------------------------- fixture */

/// Owner of every conformance account.
pub fn conformance_owner() -> EmailAddress {
    EmailAddress {
        name: Some("Conformance Owner".to_owned()),
        address: "owner@conformance.example".to_owned(),
    }
}

/// The correspondent fixture mail comes from and sent mail goes to.
pub fn correspondent() -> EmailAddress {
    EmailAddress {
        name: Some("Rowan Testbed".to_owned()),
        address: "rowan@conformance.example".to_owned(),
    }
}

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;

/// Builds the fixture: 23 messages, deterministic for a given `now`.
pub fn build_fixture(now: Instant) -> ConformanceFixture {
    let owner = conformance_owner();
    let other = correspondent();
    let mut messages = Vec::with_capacity(23);
    let mut add = |i: i64,
                   mailbox: FixtureMailbox,
                   seen: bool,
                   flagged: bool,
                   thread: Option<(&str, &[String])>| {
        let message_id = format!("<fixture-{i}@conformance.example>");
        let received_ms = now.as_millis() - (30 - i) * 7 * HOUR_MS - DAY_MS;
        let from_owner = mailbox == FixtureMailbox::Sent;
        let subject = match thread {
            Some((_, refs)) if !refs.is_empty() => "Re: Fixture thread".to_owned(),
            Some(_) => "Fixture thread".to_owned(),
            None => format!("Fixture message {i}"),
        };
        let parent = thread.and_then(|(p, _)| (!p.is_empty()).then_some(p));
        let references: Vec<String> = thread.map_or_default(|(_, r)| r.to_vec());
        let raw = compose(&Compose {
            message_id: &message_id,
            date_ms: received_ms - 60_000,
            from: if from_owner { &owner } else { &other },
            to: std::slice::from_ref(if from_owner { &other } else { &owner }),
            subject: &subject,
            text: &format!("Fixture message {i} for the adapter conformance suite.\n"),
            in_reply_to: parent,
            references: &references,
        });
        messages.push(FixtureMessage {
            message_id: message_id.clone(),
            raw: Bytes::from(raw),
            mailbox,
            seen,
            flagged,
            received_at: Instant::from_millis(received_ms).unwrap_or(now),
        });
        message_id
    };
    for i in 0..6 {
        add(i, FixtureMailbox::Archive, true, i == 2, None);
    }
    for i in 6..9 {
        add(i, FixtureMailbox::Sent, true, false, None);
    }
    let root = add(9, FixtureMailbox::Inbox, true, false, Some(("", &[])));
    let refs1 = [root.clone()];
    let reply = add(
        10,
        FixtureMailbox::Inbox,
        true,
        false,
        Some((&root, &refs1)),
    );
    let refs2 = [root, reply.clone()];
    add(
        11,
        FixtureMailbox::Inbox,
        false,
        false,
        Some((&reply, &refs2)),
    );
    for i in 12..23 {
        add(i, FixtureMailbox::Inbox, i % 3 != 0, i == 15, None);
    }
    ConformanceFixture {
        now,
        owner: owner.clone(),
        messages,
        user_mailbox_name: "Conformance Projects".to_owned(),
        confirmed_identity: owner,
        unconfirmed_identity: EmailAddress {
            name: Some("Unconfirmed Alias".to_owned()),
            address: "alias@unconfirmed.example".to_owned(),
        },
    }
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh, unique message for delivery or sending in a case.
pub fn fresh_message(
    now: Instant,
    label: &str,
    from: &EmailAddress,
    to: &[EmailAddress],
    subject: &str,
) -> (Bytes, String) {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let message_id = format!("<conf-{label}-{n}@conformance.example>");
    let raw = compose(&Compose {
        message_id: &message_id,
        date_ms: now.as_millis(),
        from,
        to,
        subject,
        text: &format!("Synthetic conformance message {label} {n}.\n"),
        in_reply_to: None,
        references: &[],
    });
    (Bytes::from(raw), message_id)
}
