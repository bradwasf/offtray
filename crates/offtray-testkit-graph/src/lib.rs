//! An in-process fake of the subset of Microsoft Graph (mail) and the
//! Microsoft identity platform's v2.0 token endpoint that
//! `offtray-provider-graph` uses, for tests only.
//!
//! [`FakeGraph::start`] serves one fake mailbox on `127.0.0.1` (ephemeral
//! port), over plain HTTP or HTTPS with a CA generated at run time. Paths
//! mirror Microsoft's: `/{tenant}/oauth2/v2.0/token` and `/v1.0/me/...`.
//! It models immutable ids (and refuses requests that do not ask for
//! them), per-folder message delta with replayable `$skiptoken` /
//! `$deltatoken` links, folder delta, moves and copies, MIME drafts and
//! `sendMail`, a soft `DELETE` that is recorded, and a `permanentDelete`
//! that is always refused and recorded. The control API delivers mail,
//! changes and moves messages as another client would, expires delta
//! tokens, revokes tokens, injects faults (throttling with `Retry-After`,
//! 5xx, delays, stalls, connection drops after the request body, malformed
//! JSON, redirects) and exposes a request log and a max-in-flight counter.

mod faults;
mod mime;
mod oauth;
mod server;
mod state;
mod tls;

pub use faults::{Fault, FaultAction, FaultId, FaultMatch, RequestRecord, Route};
pub use oauth::{
    Consent, DEFAULT_GRANTED, GRAPH_RESOURCE, TokenBehaviour, TokenPair, error_body, s256,
};
pub use server::{
    DeliverOptions, FakeGraph, FakeOptions, MAX_MIME_REQUEST, encode_segment, graph_error_body,
};
pub use state::{
    DeleteRecord, FlagStatus, Folder, Mailbox, SentRecord, StoredMessage, WELL_KNOWN, iso,
    parse_iso,
};
pub use tls::{CertKind, KxGroups, TlsOptions};
