//! Web Push for Offtray (RFC 8030 delivery, RFC 8291 message encryption,
//! RFC 8292 VAPID), built from AWS-LC primitives.
//!
//! - [`ece`]: the `aes128gcm` content coding (RFC 8188) keyed per RFC 8291;
//!   fixed-size padded messages.
//! - [`vapid`]: the server's ES256 key pair and `Authorization: vapid`
//!   header; the `sub` claim is a placeholder at a reserved domain.
//! - [`endpoint`]: endpoint and key validation, the push-service allowlist
//!   ([`endpoint::ALLOWED_PUSH_HOSTS`]).
//! - [`addr`]: the public-address rule against SSRF.
//! - [`message`]: the payload contract (`{"v":1,"kind":...}`), request
//!   building, status classification.
//! - [`transport`]: the HTTPS transport (Rustls + AWS-LC via
//!   `offtray-tls`), timeouts, cancellation, no redirects.
//!
//! The crate knows nothing about storage, sessions or the engine: the
//! server decides whom to notify and when (see `offtray-server`'s `push`
//! module). Nothing here logs an endpoint, a key or a payload.

pub mod addr;
pub mod b64;
pub mod ece;
pub mod endpoint;
pub mod message;
#[cfg(feature = "test-support")]
pub mod testing;
pub mod transport;
pub mod vapid;

pub use endpoint::{
    ALLOWED_PUSH_HOSTS, EndpointError, PushEndpoint, PushService, SubscriptionKeys,
};
pub use message::{Delivery, PushPayload, PushRequest, build_request, classify};
pub use transport::{
    HttpsTransport, PushResponse, PushTransport, Resolve, SystemResolver, TransportError,
};
pub use vapid::{VAPID_SUBJECT, VapidError, VapidKey};
