//! The provider adapter conformance suite.
//!
//! A provider crate implements [`ConformanceHarness`] (one per configuration
//! it tests) and runs the suite from a `harness = false` test target:
//!
//! ```text
//! // tests/conformance.rs, with `[[test]] name = "conformance" harness = false`
//! offtray_testkit::conformance_main!(MyHarness::labels(), MyHarness::folders());
//! ```
//!
//! Every case becomes its own test, named `<harness>::<case>`; cases whose
//! capability or control feature is missing are reported as
//! `ignored, <reason>`, never passed silently. [`cases`] and [`run_case`]
//! are public for crates that want to drive cases themselves.

mod cases;
mod harness;
mod mirror;
mod runner;

pub use cases::{Case, CaseFailure, CaseOutcome, CaseResult, Requirement, cases, run_case};
pub use harness::{
    ConformanceControl, ConformanceFixture, ConformanceHarness, ConformanceSubject, DEFAULT_NOW,
    Features, FixtureMailbox, FixtureMessage, HarnessError, RawFidelity, SentEnvelope,
    StallOperation, StallRelease, build_fixture, conformance_owner, correspondent, fresh_message,
};
pub use mirror::{
    MAX_BATCHES_PER_RUN, Mirror, SyncRun, pull_all, run_sync, run_sync_from, upsert_ids,
};
pub use runner::{CASE_TIMEOUT, run_main};

/// Runs a single case by id against `harness` (for an ad-hoc `#[tokio::test]`).
pub async fn run_case_by_id(harness: &dyn ConformanceHarness, id: &str) -> CaseOutcome {
    match cases().into_iter().find(|c| c.id == id) {
        Some(case) => run_case(harness, &case).await,
        None => CaseOutcome::Failed(format!("no conformance case named {id}")),
    }
}
