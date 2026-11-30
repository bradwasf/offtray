//! Test-only Rust client for the fake IMAP server and SMTP sink of
//! `packages/testing-protocols`.
//!
//! [`FakeServers::spawn`] starts `node --import tsx
//! packages/testing-protocols/src/cli.ts` from the repository root as a child
//! process and talks to it over newline-delimited JSON on stdin/stdout. Every
//! method of the CLI has a typed wrapper ([`api`]); [`SyntheticMessage`] builds
//! messages with reserved domains. Everything listens on 127.0.0.1 with
//! runtime-generated certificates.
//!
//! The child is killed when the [`FakeServers`] value is dropped and exits on
//! its own when its stdin closes. Set `OFFTRAY_SKIP_PROTOCOL_TESTS=1` to skip
//! (visibly) where Node or the pnpm install is unavailable; otherwise a
//! missing prerequisite is a clear error.

pub mod api;
mod message;
mod process;

pub use api::*;
pub use message::{SyntheticMessage, rfc5322_date};
pub use process::{
    FakeServers, FakesError, NODE_ENV, REPO_ROOT_ENV, Result, SKIP_ENV, repo_root, skip_requested,
};

/// Starts the fakes for a test, or returns from the test early (with a
/// visible notice) when `OFFTRAY_SKIP_PROTOCOL_TESTS=1`. Panics with a clear
/// message when the prerequisites are missing.
#[macro_export]
macro_rules! fakes_or_skip {
    () => {
        match $crate::FakeServers::spawn_or_skip(module_path!()).await {
            Ok(Some(fakes)) => fakes,
            Ok(None) => return,
            Err(error) => panic!("protocol fakes unavailable: {error}"),
        }
    };
}
