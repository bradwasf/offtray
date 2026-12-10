//! Authentication, request guards, secret storage and the cryptographic
//! helpers of the Offtray server.
//!
//! The crate is framework-agnostic: the HTTP server feeds it header values,
//! request bodies (already validated with the contract's `Validate`) and its
//! storage adapters, and maps the outcomes to responses. Persistence sits
//! behind async traits ([`sessions::SessionStore`], [`codes::CodeStore`],
//! [`recovery::RecoveryStore`], `passkeys::PasskeyStore`,
//! [`secret_store::SecretStore`]), each with an in-memory implementation for
//! tests and demo mode.
//!
//! See the README for the public API, defaults, wire formats and library
//! choices.

pub mod bootstrap;
pub mod clock;
pub mod codes;
pub mod cookies;
pub mod crypto;
pub mod enrollment;
pub mod error;
mod fsutil;
pub mod guards;
pub mod host_config;
pub mod keys;
#[cfg(feature = "passkeys")]
pub mod passkeys;
pub mod passphrase;
pub mod rate_limit;
pub mod recovery;
pub mod redact;
pub mod secret;
pub mod secret_store;
pub mod sessions;
pub mod tokens;

pub use error::StoreError;
pub use secret::{Key32, SecretBytes, SecretString};

// The traits and types every user of the crate needs, at the root.
pub use codes::{CodeManager, CodeStore};
#[cfg(feature = "passkeys")]
pub use passkeys::{PasskeyManager, PasskeyStore};
pub use recovery::{RecoveryCodeManager, RecoveryStore};
pub use secret_store::SecretStore;
pub use sessions::{SessionManager, SessionStore};
