//! Generic IMAP + SMTP provider adapter for Offtray.
//!
//! - [`ImapSmtpProviderFactory`]: presets, account setup (validates, runs the
//!   endpoint policy, authenticates to IMAP and SMTP without sending mail),
//!   adapter creation and the step-by-step connection test.
//! - [`ImapSmtpAdapter`]: `ProviderAdapter` with pull-based sync, mutations,
//!   drafts, SMTP submission and IMAP IDLE.
//! - [`endpoint`]: the endpoint/SSRF policy with an injectable resolver.
//! - [`keys`]: mailbox and message key encoding.
//!
//! Transport security comes from `offtray-tls`: implicit TLS or mandatory
//! STARTTLS only, verification always on, no plaintext fallback, no
//! credentials before TLS.

mod adapter;
pub mod config;
mod cursor;
pub mod endpoint;
mod errors;
mod factory;
mod idle;
mod imap;
pub mod keys;
mod mailboxes;
mod message;
mod mutations;
mod mutf7;
pub mod presets;
mod smtp;
mod sync;
mod uidset;

pub use adapter::{ImapSmtpAdapter, PRIMARY_IDENTITY_KEY, unknown_capabilities};
pub use config::{Backoff, ImapSmtpConfig, ImapSmtpCredentials, RuntimeOptions, Timeouts};
pub use factory::ImapSmtpProviderFactory;
pub use mailboxes::FALLBACK_NAMES;
