//! An in-process fake of the subset of the Gmail API and Google's OAuth 2.0
//! endpoints that `offtray-provider-gmail` uses, for tests only.
//!
//! [`FakeGmail::start`] serves one fake account on `127.0.0.1` (ephemeral
//! port), over plain HTTP or HTTPS with a CA generated at run time. Paths
//! mirror Google's: `/token`, `/revoke`, `/gmail/v1/users/me/...`. The
//! control API delivers mail, changes labels as another client would,
//! expires history, revokes tokens, injects faults (rate limits with
//! `Retry-After`, 5xx, delays, stalls, connection drops after the request
//! body, malformed JSON, redirects) and exposes a request log and a
//! max-in-flight counter. See the README for the behaviour it models.

mod faults;
mod mime;
mod oauth;
mod server;
mod state;
mod tls;

pub use faults::{Fault, FaultAction, FaultId, FaultMatch, RequestRecord, Route};
pub use oauth::{Consent, DEFAULT_SCOPE, TokenBehaviour, TokenPair, s256};
pub use server::{DeliverOptions, FakeGmail, FakeOptions, google_error_body};
pub use state::{
    HistoryKind, HistoryRecord, Label, Mailbox, PROTECTED_LABELS, SYSTEM_LABELS, SendAsEntry,
    SentRecord, StoredMessage,
};
pub use tls::{CertKind, KxGroups, TlsOptions};
