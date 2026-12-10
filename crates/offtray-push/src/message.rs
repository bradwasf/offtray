//! What a push message says, and building the request that carries it.
//!
//! The payload contract shared with the service worker (JSON, then
//! encrypted with [`crate::ece`]):
//!
//! ```text
//! {"v":1,"kind":"new_mail"}               new inbox mail, no count
//! {"v":1,"kind":"new_mail","count":3}     with the owner's "include count" on
//! {"v":1,"kind":"test"}                   the Settings test button
//! ```
//!
//! Nothing else ever goes in: no subject, sender, account, address or body.

use std::fmt;
use std::time::Duration;

use bytes::Bytes;
use serde::Serialize;

use crate::ece::{self, EceError};
use crate::endpoint::{PushEndpoint, SubscriptionKeys};
use crate::vapid::{JWT_LIFETIME, VapidError, VapidKey};

/// Largest count sent (larger counts are sent as this value).
pub const MAX_COUNT: u64 = 999_999;

/// One push message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushPayload {
    /// New inbox mail; `count` only when the owner asked for it.
    NewMail { count: Option<u64> },
    /// The Settings test button.
    Test,
}

#[derive(Serialize)]
struct Wire {
    v: u8,
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    count: Option<u64>,
}

impl PushPayload {
    /// The exact JSON of the payload contract.
    pub fn to_json(self) -> Vec<u8> {
        let wire = match self {
            Self::NewMail { count } => Wire {
                v: 1,
                kind: "new_mail",
                count: count.filter(|c| *c > 0).map(|c| c.min(MAX_COUNT)),
            },
            Self::Test => Wire {
                v: 1,
                kind: "test",
                count: None,
            },
        };
        serde_json::to_vec(&wire).unwrap_or_else(|_| br#"{"v":1,"kind":"new_mail"}"#.to_vec())
    }

    /// How long the push service keeps the message for an unreachable
    /// device (`TTL`, RFC 8030 section 5.2).
    pub const fn ttl(self) -> Duration {
        match self {
            Self::NewMail { .. } => Duration::from_hours(12),
            Self::Test => Duration::from_mins(5),
        }
    }

    /// `Urgency` (RFC 8030 section 5.3).
    pub const fn urgency(self) -> &'static str {
        "normal"
    }

    /// `Topic` (RFC 8030 section 5.4): a newer new-mail notice replaces one
    /// still queued for a sleeping device instead of stacking up.
    pub const fn topic(self) -> Option<&'static str> {
        match self {
            Self::NewMail { .. } => Some("mail"),
            Self::Test => None,
        }
    }
}

/// An HTTP request to a push service. `Debug` hides the endpoint path, the
/// authorization and the body.
#[derive(Clone)]
pub struct PushRequest {
    pub endpoint: PushEndpoint,
    pub authorization: String,
    pub ttl_secs: u64,
    pub urgency: &'static str,
    pub topic: Option<&'static str>,
    pub body: Bytes,
}

impl fmt::Debug for PushRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushRequest")
            .field("endpoint", &self.endpoint)
            .field("ttl_secs", &self.ttl_secs)
            .field("urgency", &self.urgency)
            .field("body_len", &self.body.len())
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BuildError {
    #[error(transparent)]
    Encrypt(#[from] EceError),
    #[error(transparent)]
    Vapid(#[from] VapidError),
}

/// Encrypts `payload` for the subscription and signs the VAPID header.
pub fn build_request(
    endpoint: &PushEndpoint,
    keys: &SubscriptionKeys,
    vapid: &VapidKey,
    payload: PushPayload,
    now_unix: u64,
) -> Result<PushRequest, BuildError> {
    let body = ece::encrypt(&keys.p256dh, &keys.auth, &payload.to_json())?;
    let authorization =
        vapid.authorization(&endpoint.origin(), now_unix + JWT_LIFETIME.as_secs())?;
    Ok(PushRequest {
        endpoint: endpoint.clone(),
        authorization,
        ttl_secs: payload.ttl().as_secs(),
        urgency: payload.urgency(),
        topic: payload.topic(),
        body: Bytes::from(body),
    })
}

/// What a push service's answer means for the subscription.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    /// 200, 201, 202: accepted.
    Delivered,
    /// 404, 410: the subscription no longer exists; delete it.
    Gone,
    /// 429: slow down; `Retry-After` if the service gave one.
    TooManyRequests(Option<Duration>),
    /// 5xx: try again later.
    Retry(u16),
    /// 413: the payload was too large (never expected: payloads are fixed
    /// size); not retried.
    TooLarge,
    /// Other answers (400, 401, 403 for a token the service refused, 3xx:
    /// redirects are never followed): not retried.
    Rejected(u16),
}

/// Classifies a push service's status code.
pub fn classify(status: u16, retry_after: Option<Duration>) -> Delivery {
    match status {
        200..=202 => Delivery::Delivered,
        404 | 410 => Delivery::Gone,
        413 => Delivery::TooLarge,
        429 => Delivery::TooManyRequests(retry_after),
        500..=599 => Delivery::Retry(status),
        _ => Delivery::Rejected(status),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn payload_contract_is_exact() {
        assert_eq!(
            PushPayload::NewMail { count: None }.to_json(),
            br#"{"v":1,"kind":"new_mail"}"#
        );
        assert_eq!(
            PushPayload::NewMail { count: Some(3) }.to_json(),
            br#"{"v":1,"kind":"new_mail","count":3}"#
        );
        assert_eq!(
            PushPayload::NewMail { count: Some(0) }.to_json(),
            br#"{"v":1,"kind":"new_mail"}"#
        );
        assert_eq!(
            PushPayload::NewMail {
                count: Some(u64::MAX)
            }
            .to_json(),
            br#"{"v":1,"kind":"new_mail","count":999999}"#
        );
        assert_eq!(PushPayload::Test.to_json(), br#"{"v":1,"kind":"test"}"#);
        assert!(
            PushPayload::NewMail {
                count: Some(u64::MAX)
            }
            .to_json()
            .len()
                < ece::MAX_PLAINTEXT_LEN
        );
    }

    #[test]
    fn statuses() {
        assert_eq!(classify(201, None), Delivery::Delivered);
        assert_eq!(classify(410, None), Delivery::Gone);
        assert_eq!(classify(404, None), Delivery::Gone);
        assert_eq!(classify(413, None), Delivery::TooLarge);
        assert_eq!(
            classify(429, Some(Duration::from_secs(5))),
            Delivery::TooManyRequests(Some(Duration::from_secs(5)))
        );
        assert_eq!(classify(503, None), Delivery::Retry(503));
        assert_eq!(classify(301, None), Delivery::Rejected(301));
        assert_eq!(classify(403, None), Delivery::Rejected(403));
    }
}
