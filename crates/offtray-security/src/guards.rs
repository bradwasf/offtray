//! Framework-agnostic request guards: pure functions from header values to a
//! decision. The HTTP layer maps a Host rejection to `forbidden` and an
//! Origin rejection to `origin_rejected` (both 403), before any session
//! lookup.
//!
//! # Host (DNS-rebinding defence)
//!
//! The `Host` header is lower-cased (host names are case-insensitive) and
//! must then **equal** one of: `127.0.0.1:<port>`, `localhost:<port>` (plus
//! the bare names when the port is 80), or the host of a registered HTTPS
//! origin (`host` or `host:443` for the default port, `host:<port>`
//! otherwise). Anything else is refused: a missing or repeated header,
//! trailing dots, userinfo, IPv6 literals, alternative IPv4 spellings
//! (`127.1`, `0x7f.0.0.1`, `2130706433`), other ports, other hosts,
//! whitespace, lists and any character outside `[a-z0-9.:-]`.
//!
//! # Origin
//!
//! Origins are compared byte-for-byte (browsers serialize them in lower case
//! without a default port; a non-canonical spelling is not a browser).
//! Allowed: `http://127.0.0.1:<port>`, `http://localhost:<port>` (and the
//! port-less forms on port 80) and every registered HTTPS origin.
//!
//! | [`OriginRule`] | Applies to | `Sec-Fetch-Site` (if sent) | `Origin` |
//! | --- | --- | --- | --- |
//! | `StateChanging` | every method except GET and HEAD (CSRF token checked separately) | must be `same-origin` | required, not `null`, allowed |
//! | `EventStream` | `GET /api/v1/events` | must be `same-origin` | if sent: allowed, not `null`; **at least one of the two headers must be present** |
//! | `SafeRead` | every other GET and HEAD, incl. top-level navigations | `same-origin` or `none` | may be omitted; if sent: allowed, not `null` |
//!
//! What a same-origin GET navigation may omit: browsers send no `Origin` on
//! same-origin GET/HEAD requests (fetch "basic" tainting), and a typed URL or
//! bookmark carries `Sec-Fetch-Site: none`. So `SafeRead` accepts a missing
//! `Origin`, and `none`. `same-site` is always refused because every other
//! port on 127.0.0.1 is "same site". A same-origin `EventSource` sends no
//! `Origin` but every current engine sends `Sec-Fetch-Site: same-origin`, so
//! the event stream requires one of the two. Clients that send neither
//! header (the desktop app's own HTTP client, curl) pass `SafeRead` only and
//! still need a valid session cookie; the desktop app must send `Origin` on
//! its bootstrap exchange (a POST).
//!
//! # Forwarded headers
//!
//! `X-Forwarded-For/-Proto/-Host` are ignored unless the socket peer is a
//! configured trusted proxy. Even then they only yield a client address
//! (right-most hop that is not itself a trusted proxy), protocol and host for
//! rate limiting and logs. They are never authentication, and never feed the
//! Host or Origin checks.

use std::collections::HashSet;
use std::net::IpAddr;

use crate::host_config::ValidatedHostConfig;

/// A request header as the guards see it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderInput<'a> {
    Absent,
    Single(&'a str),
    /// Sent more than once.
    Multiple,
    /// Not valid UTF-8 / visible ASCII.
    Invalid,
}

impl<'a> HeaderInput<'a> {
    /// From every value of the header, in order (`None` for a value that is
    /// not valid UTF-8).
    pub fn from_values<I>(values: I) -> Self
    where
        I: IntoIterator<Item = Option<&'a str>>,
    {
        let mut it = values.into_iter();
        match (it.next(), it.next()) {
            (None, _) => Self::Absent,
            (Some(None), None) => Self::Invalid,
            (Some(Some(v)), None) => Self::Single(v),
            (Some(_), Some(_)) => Self::Multiple,
        }
    }

    pub const fn from_option(value: Option<&'a str>) -> Self {
        match value {
            None => Self::Absent,
            Some(v) => Self::Single(v),
        }
    }
}

/// Why a guard refused a request. Safe to log (contains no header values).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GuardRejection {
    HostMissing,
    HostMultiple,
    HostInvalid,
    HostNotAllowed,
    HeaderMultiple,
    HeaderInvalid,
    OriginMissing,
    OriginNull,
    OriginMismatch,
    FetchSiteRejected,
}

impl GuardRejection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::HostMissing => "host_missing",
            Self::HostMultiple => "host_multiple",
            Self::HostInvalid => "host_invalid",
            Self::HostNotAllowed => "host_not_allowed",
            Self::HeaderMultiple => "header_multiple",
            Self::HeaderInvalid => "header_invalid",
            Self::OriginMissing => "origin_missing",
            Self::OriginNull => "origin_null",
            Self::OriginMismatch => "origin_mismatch",
            Self::FetchSiteRejected => "fetch_site_rejected",
        }
    }

    /// True for the Host check (`forbidden`), false for Origin checks
    /// (`origin_rejected`).
    pub const fn is_host(self) -> bool {
        matches!(
            self,
            Self::HostMissing | Self::HostMultiple | Self::HostInvalid | Self::HostNotAllowed
        )
    }
}

/// Which allowed host a request addressed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HostMatch {
    /// `127.0.0.1` or `localhost` on the server's port (plain HTTP).
    Loopback,
    /// A registered HTTPS origin: cookies must be `Secure` and `__Host-`.
    Registered,
}

impl HostMatch {
    /// Whether the session cookie for this host is the `Secure`/`__Host-` one.
    pub const fn secure(self) -> bool {
        matches!(self, Self::Registered)
    }
}

/// Origin requirement of a request (see module docs).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OriginRule {
    StateChanging,
    EventStream,
    SafeRead,
}

impl OriginRule {
    /// The rule for `method` (case-insensitive); `is_event_stream` for
    /// `GET /api/v1/events`.
    pub fn for_request(method: &str, is_event_stream: bool) -> Self {
        if method.eq_ignore_ascii_case("GET") || method.eq_ignore_ascii_case("HEAD") {
            if is_event_stream {
                Self::EventStream
            } else {
                Self::SafeRead
            }
        } else {
            Self::StateChanging
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the listening port must be 1-65535")]
pub struct InvalidPort;

/// The exact Host and Origin allowlists for one listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPolicy {
    loopback_hosts: HashSet<String>,
    registered_hosts: HashSet<String>,
    origins: HashSet<String>,
}

impl HostPolicy {
    /// Allowlists for the loopback listener on `port` plus every origin of
    /// `config`.
    pub fn new(port: u16, config: &ValidatedHostConfig) -> Result<Self, InvalidPort> {
        if port == 0 {
            return Err(InvalidPort);
        }
        let mut loopback_hosts = HashSet::new();
        let mut origins = HashSet::new();
        for name in ["127.0.0.1", "localhost"] {
            loopback_hosts.insert(format!("{name}:{port}"));
            origins.insert(format!("http://{name}:{port}"));
            if port == 80 {
                loopback_hosts.insert(name.to_owned());
                origins.insert(format!("http://{name}"));
            }
        }
        let mut registered_hosts = HashSet::new();
        for o in config.origins() {
            registered_hosts.extend(o.host_header_values());
            origins.insert(o.as_str().to_owned());
        }
        Ok(Self {
            loopback_hosts,
            registered_hosts,
            origins,
        })
    }

    pub fn loopback_only(port: u16) -> Result<Self, InvalidPort> {
        Self::new(port, &ValidatedHostConfig::loopback_only())
    }

    /// True when `origin` is exactly an allowed origin.
    pub fn is_allowed_origin(&self, origin: &str) -> bool {
        self.origins.contains(origin)
    }

    /// The `Host` check.
    pub fn check_host(&self, host: HeaderInput<'_>) -> Result<HostMatch, GuardRejection> {
        let value = match host {
            HeaderInput::Absent => return Err(GuardRejection::HostMissing),
            HeaderInput::Multiple => return Err(GuardRejection::HostMultiple),
            HeaderInput::Invalid => return Err(GuardRejection::HostInvalid),
            HeaderInput::Single(v) => v,
        };
        if value.is_empty()
            || value.len() > 260
            || !value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-'))
        {
            return Err(GuardRejection::HostInvalid);
        }
        let lowered = value.to_ascii_lowercase();
        if self.loopback_hosts.contains(&lowered) {
            Ok(HostMatch::Loopback)
        } else if self.registered_hosts.contains(&lowered) {
            Ok(HostMatch::Registered)
        } else {
            Err(GuardRejection::HostNotAllowed)
        }
    }

    /// The `Origin` / `Sec-Fetch-Site` check for `rule`.
    pub fn check_origin(
        &self,
        rule: OriginRule,
        origin: HeaderInput<'_>,
        sec_fetch_site: HeaderInput<'_>,
    ) -> Result<(), GuardRejection> {
        let origin = single(origin)?;
        let site = single(sec_fetch_site)?;
        if let Some(site) = site {
            let ok = site.eq_ignore_ascii_case("same-origin")
                || (rule == OriginRule::SafeRead && site.eq_ignore_ascii_case("none"));
            if !ok {
                return Err(GuardRejection::FetchSiteRejected);
            }
        }
        match origin {
            None => match rule {
                OriginRule::StateChanging => Err(GuardRejection::OriginMissing),
                OriginRule::EventStream if site.is_none() => Err(GuardRejection::OriginMissing),
                OriginRule::EventStream | OriginRule::SafeRead => Ok(()),
            },
            Some("null") => Err(GuardRejection::OriginNull),
            Some(o) if self.origins.contains(o) => Ok(()),
            Some(_) => Err(GuardRejection::OriginMismatch),
        }
    }
}

fn single(h: HeaderInput<'_>) -> Result<Option<&str>, GuardRejection> {
    match h {
        HeaderInput::Absent => Ok(None),
        HeaderInput::Single(v) => Ok(Some(v)),
        HeaderInput::Multiple => Err(GuardRejection::HeaderMultiple),
        HeaderInput::Invalid => Err(GuardRejection::HeaderInvalid),
    }
}

/* ------------------------------------------------------- forwarded headers */

/// Exact addresses of trusted reverse proxies. Empty (the default) trusts none.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrustedProxies(Vec<IpAddr>);

impl TrustedProxies {
    pub fn none() -> Self {
        Self::default()
    }

    pub fn new(addresses: impl IntoIterator<Item = IpAddr>) -> Self {
        Self(addresses.into_iter().map(|a| a.to_canonical()).collect())
    }

    pub fn contains(&self, addr: IpAddr) -> bool {
        self.0.contains(&addr.to_canonical())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// The `X-Forwarded-*` values of a request (every header line, in order).
#[derive(Debug, Clone, Copy, Default)]
pub struct ForwardedHeaders<'a> {
    pub forwarded_for: &'a [&'a str],
    pub forwarded_proto: &'a [&'a str],
    pub forwarded_host: &'a [&'a str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ForwardedProto {
    Http,
    Https,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardedDecision {
    /// True only when the socket peer is a configured trusted proxy.
    pub trusted: bool,
    /// Address for rate limiting and audit logs. Never for authentication.
    pub client_address: IpAddr,
    /// Protocol reported by the trusted proxy.
    pub protocol: Option<ForwardedProto>,
    /// Host reported by the trusted proxy (lower case, `[a-z0-9.:-]` only).
    pub host: Option<String>,
}

/// Decides whether forwarded headers may be used (see module docs).
pub fn decide_forwarded(
    peer: IpAddr,
    headers: &ForwardedHeaders<'_>,
    trusted: &TrustedProxies,
) -> ForwardedDecision {
    let peer = peer.to_canonical();
    if !trusted.contains(peer) {
        return ForwardedDecision {
            trusted: false,
            client_address: peer,
            protocol: None,
            host: None,
        };
    }
    let mut client = peer;
    let chain = list(headers.forwarded_for);
    for entry in chain.iter().rev() {
        let Ok(addr) = entry.parse::<IpAddr>() else {
            break;
        };
        client = addr.to_canonical();
        if !trusted.contains(client) {
            break;
        }
    }
    let protocol =
        list(headers.forwarded_proto)
            .last()
            .and_then(|p| match p.to_ascii_lowercase().as_str() {
                "http" => Some(ForwardedProto::Http),
                "https" => Some(ForwardedProto::Https),
                _ => None,
            });
    let host = list(headers.forwarded_host)
        .last()
        .map(|h| h.to_ascii_lowercase())
        .filter(|h| {
            h.len() <= 260
                && h.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b':' | b'-'))
        });
    ForwardedDecision {
        trusted: true,
        client_address: client,
        protocol,
        host,
    }
}

/// Comma-separated entries of every header line, keeping the right-most 64.
fn list<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    let mut all: Vec<&'a str> = lines
        .iter()
        .flat_map(|l| l.split(','))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let excess = all.len().saturating_sub(64);
    all.drain(..excess);
    all
}
