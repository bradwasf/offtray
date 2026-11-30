//! Shared test support for Offtray's Rust crates.
//!
//! - [`fixtures`]: typed loaders for the synthetic fixture packs in
//!   `fixtures/` (demo personas, edge cases, hostile HTML, prompt injection).
//! - [`conformance`]: the provider adapter conformance suite every adapter
//!   must pass, with a per-case test runner.
//! - [`reserved`]: the reserved-domain rule for fabricated data.
//! - [`mail`]: tiny deterministic composing and MIME-decoding helpers.
//!
//! This crate is for tests only; nothing in it belongs in a production
//! binary.

pub mod conformance;
pub mod fixtures;
pub mod mail;
pub mod reserved;

/// Generates the `main` of a `harness = false` conformance test target.
///
/// ```text
/// offtray_testkit::conformance_main!(MockHarness::labels(), MockHarness::folders());
/// ```
#[macro_export]
macro_rules! conformance_main {
    ($($harness:expr),+ $(,)?) => {
        fn main() -> ::std::process::ExitCode {
            $crate::conformance::run_main(&[
                $(::std::sync::Arc::new($harness)
                    as ::std::sync::Arc<dyn $crate::conformance::ConformanceHarness>),+
            ])
        }
    };
}
