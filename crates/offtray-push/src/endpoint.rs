//! Push subscription endpoints and keys, validated before anything is
//! stored or contacted.
//!
//! A subscription endpoint is a URL chosen by the browser's push service.
//! Because the server POSTs to it, an endpoint is an outbound request the
//! client chooses: it must not be able to point the server anywhere else
//! (server-side request forgery). Rules:
//!
//! - `https://` only, at most [`MAX_ENDPOINT_LEN`] characters of printable
//!   ASCII, no user information, no fragment, no IP literal, port 443 or
//!   none.
//! - The host must be one of [`ALLOWED_PUSH_HOSTS`], the single list of
//!   push services Offtray delivers to (documented in
//!   `docs/features/notifications.md` and
//!   `docs/security/network-destinations.md`).
//! - Every address the host resolves to must be public
//!   ([`crate::addr::is_public`]); that check happens at connection time in
//!   the transport, which also connects only to the checked address.
//!
//! Endpoints are capability URLs (whoever knows one can send to the
//! device): [`PushEndpoint`]'s `Debug` shows only the service and host, and
//! nothing in this crate logs the path.

use std::fmt;

use crate::b64;
use crate::ece::{AUTH_SECRET_LEN, P256_POINT_LEN, is_valid_p256_point};

/// Longest accepted endpoint URL.
pub const MAX_ENDPOINT_LEN: usize = 2048;
/// Longest accepted base64url `p256dh` key (65 octets are 87 characters,
/// 88 with padding).
pub const MAX_P256DH_LEN: usize = 88;
/// Longest accepted base64url `auth` secret (16 octets are 22 characters,
/// 24 with padding).
pub const MAX_AUTH_LEN: usize = 24;

/// The push services Offtray delivers to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PushService {
    /// Safari and Home Screen web apps on iPhone, iPad and Mac.
    Apple,
    /// Chrome, Edge on Android, other Chromium browsers.
    Google,
    /// Firefox.
    Mozilla,
    /// Edge on Windows.
    Microsoft,
}

impl PushService {
    /// The wire name (`PushService` in the contract).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Google => "google",
            Self::Mozilla => "mozilla",
            Self::Microsoft => "microsoft",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "apple" => Some(Self::Apple),
            "google" => Some(Self::Google),
            "mozilla" => Some(Self::Mozilla),
            "microsoft" => Some(Self::Microsoft),
            _ => None,
        }
    }
}

/// One entry of the push-service allowlist.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AllowedHost {
    /// A host name, or with `subdomains` the parent domain.
    pub host: &'static str,
    /// `true`: any host strictly below `host` (`*.host`), not `host` itself.
    pub subdomains: bool,
    pub service: PushService,
}

/// Every host the server will deliver push messages to. Keep this list,
/// the documentation and the tests in step.
pub const ALLOWED_PUSH_HOSTS: &[AllowedHost] = &[
    // Apple Push Notification service for the web (`web.push.apple.com`).
    AllowedHost {
        host: "push.apple.com",
        subdomains: true,
        service: PushService::Apple,
    },
    // Firebase Cloud Messaging (Chrome and other Chromium browsers).
    AllowedHost {
        host: "fcm.googleapis.com",
        subdomains: false,
        service: PushService::Google,
    },
    // Mozilla autopush (Firefox).
    AllowedHost {
        host: "updates.push.services.mozilla.com",
        subdomains: false,
        service: PushService::Mozilla,
    },
    // Windows Push Notification Services (Edge on Windows), regional hosts.
    AllowedHost {
        host: "notify.windows.com",
        subdomains: true,
        service: PushService::Microsoft,
    },
];

/// Why an endpoint or key was refused. Never includes the input.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    #[error("the endpoint is too long")]
    TooLong,
    #[error("the endpoint must be an https:// URL")]
    NotHttps,
    #[error("the endpoint is not a well-formed URL")]
    Malformed,
    #[error("the endpoint must not contain user information")]
    UserInfo,
    #[error("the endpoint must use the default HTTPS port")]
    Port,
    #[error("the endpoint must name a host, not an IP address")]
    IpLiteral,
    #[error("the endpoint does not belong to a supported push service")]
    NotAllowed,
    #[error("the p256dh key is not an uncompressed P-256 public key")]
    InvalidP256dh,
    #[error("the auth secret must be 16 octets")]
    InvalidAuth,
}

/// A validated endpoint on an allowlisted push service.
#[derive(Clone, PartialEq, Eq)]
pub struct PushEndpoint {
    url: String,
    host: String,
    /// Origin-form request target: path and query.
    target: String,
    service: PushService,
}

impl fmt::Debug for PushEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushEndpoint")
            .field("service", &self.service)
            .field("host", &self.host)
            .finish_non_exhaustive()
    }
}

fn is_host_char(c: u8) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-' || c == b'.'
}

/// Characters of a path or query (RFC 3986 `pchar`, `/` and `?`, minus
/// nothing else).
fn is_target_char(c: u8) -> bool {
    c.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/?%".contains(&c)
}

fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= 253
        && host.bytes().all(is_host_char)
        && host
            .split('.')
            .all(|l| !l.is_empty() && l.len() <= 63 && !l.starts_with('-') && !l.ends_with('-'))
}

/// The allowlist entry `host` falls under.
pub fn allowed_service(host: &str) -> Option<PushService> {
    ALLOWED_PUSH_HOSTS.iter().find_map(|a| {
        let ok = if a.subdomains {
            host.strip_suffix(a.host)
                .and_then(|p| p.strip_suffix('.'))
                .is_some_and(|p| !p.is_empty())
        } else {
            host == a.host
        };
        ok.then_some(a.service)
    })
}

impl PushEndpoint {
    /// Validates `url` (see the module docs).
    pub fn parse(url: &str) -> Result<Self, EndpointError> {
        if url.len() > MAX_ENDPOINT_LEN {
            return Err(EndpointError::TooLong);
        }
        if !url.bytes().all(|c| c.is_ascii_graphic()) {
            return Err(EndpointError::Malformed);
        }
        let rest = url
            .strip_prefix("https://")
            .ok_or(EndpointError::NotHttps)?;
        let (authority, target) = match rest.find('/') {
            Some(i) => rest.split_at(i),
            None => return Err(EndpointError::Malformed),
        };
        if authority.contains('@') {
            return Err(EndpointError::UserInfo);
        }
        if authority.starts_with('[') {
            return Err(EndpointError::IpLiteral);
        }
        let host = match authority.split_once(':') {
            Some((h, "443")) => h,
            Some(_) => return Err(EndpointError::Port),
            None => authority,
        };
        if !valid_host(host) {
            return Err(EndpointError::Malformed);
        }
        if host.parse::<std::net::Ipv4Addr>().is_ok()
            || host
                .rsplit('.')
                .next()
                .is_some_and(|l| l.bytes().all(|c| c.is_ascii_digit()))
        {
            return Err(EndpointError::IpLiteral);
        }
        if target.contains('#') || !target.bytes().all(is_target_char) || target.contains("/../") {
            return Err(EndpointError::Malformed);
        }
        let service = allowed_service(host).ok_or(EndpointError::NotAllowed)?;
        Ok(Self {
            url: url.to_owned(),
            host: host.to_owned(),
            target: target.to_owned(),
            service,
        })
    }

    /// The endpoint as given. A capability URL: never log it.
    pub fn as_str(&self) -> &str {
        &self.url
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    /// Path and query (the request target).
    pub fn target(&self) -> &str {
        &self.target
    }

    pub fn service(&self) -> PushService {
        self.service
    }

    /// `https://host`: the VAPID audience.
    pub fn origin(&self) -> String {
        format!("https://{}", self.host)
    }
}

/// A subscription's validated keys.
#[derive(Clone, PartialEq, Eq)]
pub struct SubscriptionKeys {
    /// Uncompressed P-256 point (65 octets).
    pub p256dh: Vec<u8>,
    /// Authentication secret (16 octets).
    pub auth: Vec<u8>,
}

impl fmt::Debug for SubscriptionKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SubscriptionKeys").finish_non_exhaustive()
    }
}

impl SubscriptionKeys {
    /// Decodes and checks the base64url keys of `PushSubscription.toJSON()`.
    pub fn parse(p256dh: &str, auth: &str) -> Result<Self, EndpointError> {
        let p = (p256dh.len() <= MAX_P256DH_LEN)
            .then(|| b64::decode(p256dh))
            .flatten()
            .filter(|k| k.len() == P256_POINT_LEN && is_valid_p256_point(k))
            .ok_or(EndpointError::InvalidP256dh)?;
        let a = (auth.len() <= MAX_AUTH_LEN)
            .then(|| b64::decode(auth))
            .flatten()
            .filter(|k| k.len() == AUTH_SECRET_LEN)
            .ok_or(EndpointError::InvalidAuth)?;
        Ok(Self { p256dh: p, auth: a })
    }

    /// From stored bytes (checked again).
    pub fn from_bytes(p256dh: Vec<u8>, auth: Vec<u8>) -> Result<Self, EndpointError> {
        if p256dh.len() != P256_POINT_LEN || p256dh.first() != Some(&0x04) {
            return Err(EndpointError::InvalidP256dh);
        }
        if auth.len() != AUTH_SECRET_LEN {
            return Err(EndpointError::InvalidAuth);
        }
        Ok(Self { p256dh, auth })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn accepts_the_real_shapes_of_each_service() {
        for (url, service) in [
            (
                "https://web.push.apple.com/QGuQyavXutnMH-ABCDEF",
                PushService::Apple,
            ),
            (
                "https://fcm.googleapis.com/fcm/send/dGVzdA:APA91b-token",
                PushService::Google,
            ),
            ("https://fcm.googleapis.com/wp/dGVzdA", PushService::Google),
            (
                "https://updates.push.services.mozilla.com/wpush/v2/gAAAAABk",
                PushService::Mozilla,
            ),
            (
                "https://wns2-par02p.notify.windows.com/w/?token=BQYAAAB%2bAbC",
                PushService::Microsoft,
            ),
            (
                "https://fcm.googleapis.com:443/fcm/send/x",
                PushService::Google,
            ),
        ] {
            let e = PushEndpoint::parse(url).unwrap();
            assert_eq!(e.service(), service, "{url}");
            assert_eq!(e.as_str(), url);
            assert!(e.target().starts_with('/'));
            assert!(
                !format!("{e:?}").contains(e.target()),
                "Debug hides the path"
            );
        }
        assert_eq!(
            PushEndpoint::parse("https://web.push.apple.com/abc")
                .unwrap()
                .origin(),
            "https://web.push.apple.com"
        );
    }

    #[test]
    fn refuses_everything_else() {
        use EndpointError as E;
        let cases: &[(&str, EndpointError)] = &[
            ("http://fcm.googleapis.com/fcm/send/x", E::NotHttps),
            ("HTTPS://fcm.googleapis.com/fcm/send/x", E::NotHttps),
            ("wss://fcm.googleapis.com/x", E::NotHttps),
            ("https://fcm.googleapis.com", E::Malformed),
            ("https://user:pw@fcm.googleapis.com/x", E::UserInfo),
            ("https://fcm.googleapis.com@127.0.0.1/x", E::UserInfo),
            ("https://fcm.googleapis.com:8443/x", E::Port),
            ("https://fcm.googleapis.com:/x", E::Port),
            ("https://127.0.0.1/x", E::IpLiteral),
            ("https://[::1]/x", E::IpLiteral),
            ("https://169.254.169.254/latest/meta-data", E::IpLiteral),
            ("https://2130706433/x", E::IpLiteral),
            ("https://localhost/x", E::NotAllowed),
            ("https://push.apple.com/x", E::NotAllowed),
            ("https://evilpush.apple.com.example.com/x", E::NotAllowed),
            ("https://fcm.googleapis.com.example.com/x", E::NotAllowed),
            ("https://xfcm.googleapis.com/x", E::NotAllowed),
            ("https://sub.fcm.googleapis.com/x", E::NotAllowed),
            ("https://notify.windows.com/x", E::NotAllowed),
            ("https://example.com/x", E::NotAllowed),
            ("https://FCM.googleapis.com/x", E::Malformed),
            ("https://fcm.googleapis.com./x", E::Malformed),
            ("https://fcm..googleapis.com/x", E::Malformed),
            ("https://fcm.googleapis.com/x#frag", E::Malformed),
            ("https://fcm.googleapis.com/a b", E::Malformed),
            ("https://fcm.googleapis.com/a\\b", E::Malformed),
            ("https://fcm.googleapis.com/a/../b", E::Malformed),
            ("https://fcm.googleapis.com/\u{e9}", E::Malformed),
        ];
        for (url, want) in cases {
            assert_eq!(PushEndpoint::parse(url).unwrap_err(), *want, "{url}");
        }
        let long = format!(
            "https://fcm.googleapis.com/{}",
            "a".repeat(MAX_ENDPOINT_LEN)
        );
        assert_eq!(PushEndpoint::parse(&long).unwrap_err(), E::TooLong);
    }

    #[test]
    fn keys_are_bounded_and_checked() {
        let p = "BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4";
        let a = "BTBZMqHH6r4Tts7J_aSIgg";
        let k = SubscriptionKeys::parse(p, a).unwrap();
        assert_eq!((k.p256dh.len(), k.auth.len()), (65, 16));
        assert!(SubscriptionKeys::parse(&format!("{p}="), &format!("{a}==")).is_ok());
        assert_eq!(
            SubscriptionKeys::parse(&p[..80], a).unwrap_err(),
            EndpointError::InvalidP256dh
        );
        assert_eq!(
            SubscriptionKeys::parse(&format!("{p}AAAA"), a).unwrap_err(),
            EndpointError::InvalidP256dh
        );
        // 65 octets that are not a point on the curve.
        let not_point = b64::encode(&[4u8; 65]);
        assert_eq!(
            SubscriptionKeys::parse(&not_point, a).unwrap_err(),
            EndpointError::InvalidP256dh
        );
        assert_eq!(
            SubscriptionKeys::parse(p, "BTBZMqHH6r4Tts7J_aSI").unwrap_err(),
            EndpointError::InvalidAuth
        );
        assert_eq!(
            SubscriptionKeys::parse(p, &"A".repeat(4096)).unwrap_err(),
            EndpointError::InvalidAuth
        );
        assert!(!format!("{k:?}").contains("p256dh: ["));
    }
}
