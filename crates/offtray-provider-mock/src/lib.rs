//! A faithful, deterministic, in-memory mail provider for demo mode and
//! tests. It never touches the network.
//!
//! - [`MockMailServer`]: provider-side state of one account, in the
//!   `labels` (Gmail-like) or `folders` (IMAP-like) model, with a control
//!   API for tests and demos (deliver mail, act as another client, change
//!   mailboxes, expire cursors, revoke credentials, inject failures, chaos,
//!   virtual time, snapshots, live demo).
//! - [`MockProvider`]: the [`ProviderAdapter`](offtray_contracts::provider::ProviderAdapter)
//!   over a server.
//! - [`MockProviderFactory`]: the `mock` [`ProviderFactory`](offtray_contracts::provider::ProviderFactory).
//!
//! The two demo personas are embedded at compile time (deflate-compressed)
//! and inflated only when an account needs them. All data is fabricated;
//! every address and host is on a reserved domain.

mod adapter;
mod cursor;
mod data;
mod factory;
mod failures;
mod live;
mod mime;
mod server;
mod time;
mod util;

use std::fmt;
use std::str::FromStr;

use offtray_contracts::Instant;
use serde::{Deserialize, Serialize};

pub use adapter::{AdapterOptions, MockProvider};
pub use data::large::LARGE_MAX;
pub use data::pack::{EmbeddedPackSizes, embedded_pack_sizes};
pub use data::{CustomDataset, CustomMessage, DatasetSpec, Location};
pub use factory::{
    AccountProfile, MOCK_PRESET_ID, MockAccountConfig, MockFactoryOptions, MockProviderFactory,
    mock_preset,
};
pub use failures::{FailureInjector, FailureRule, Operation, PartialFailure, RuleId, StallGuard};
pub use live::LiveDemoOptions;
pub use server::{
    Chaos, DEFAULT_MAX_LOG_ENTRIES, DeliverOptions, Flag, MockMailServer, MockServerBuilder,
    SentOutcome, SentRecord, SnapshotError, SystemFolder,
};
pub use time::{MockTime, VirtualClock};

/// Seed of the shipped demo data.
pub const DEFAULT_SEED: &str = "offtray-demo-v1";

/// `2026-11-30T12:00:00Z`: the instant the demo packs were generated at. A
/// server anchored here serves the packs byte for byte (no rebasing).
pub const DEMO_REFERENCE_NOW: Instant = match Instant::from_millis(1_796_040_000_000) {
    Ok(i) => i,
    Err(_) => Instant::UNIX_EPOCH,
};

/// The two demo personas: two accounts of one fictional owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Persona {
    Personal,
    Work,
}

impl Persona {
    pub const ALL: [Self; 2] = [Self::Personal, Self::Work];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Personal => "personal",
            Self::Work => "work",
        }
    }

    pub const fn title(self) -> &'static str {
        match self {
            Self::Personal => "Personal",
            Self::Work => "Work",
        }
    }
}

impl fmt::Display for Persona {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for Persona {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "personal" => Ok(Self::Personal),
            "work" => Ok(Self::Work),
            _ => Err(()),
        }
    }
}

/// Test and tooling hooks: deterministic date helpers used to verify rebasing.
#[doc(hidden)]
pub mod testing {
    /// RFC 5322 date of a UTC instant in a zone (`Tue, 10 Nov 2026 12:58:56 +0100`).
    pub fn format_rfc5322(utc_ms: i64, zone_minutes: i32) -> String {
        crate::util::format_rfc5322(utc_ms, zone_minutes)
    }

    /// Parses an RFC 5322 date to epoch milliseconds.
    pub fn parse_rfc5322_date(s: &str) -> Option<i64> {
        crate::util::parse_rfc5322_date(s)
    }

    /// Weekday name of a UTC instant in a zone.
    pub fn weekday_name(utc_ms: i64, zone_minutes: i32) -> &'static str {
        crate::util::weekday_name(utc_ms, zone_minutes)
    }
}
