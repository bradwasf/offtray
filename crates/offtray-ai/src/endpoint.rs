//! The owner-configured endpoint, restricted to loopback.
//!
//! Accepted, and nothing else:
//!
//! - `http://127.a.b.c:PORT` (a strict dotted-decimal IPv4 address in
//!   `127.0.0.0/8`);
//! - `http://[::1]:PORT`;
//! - `http://localhost:PORT`, which is **never resolved**: it stands for
//!   `127.0.0.1` and `::1` directly, so a hosts file, a resolver or DNS can
//!   never point it elsewhere.
//!
//! An optional single trailing `/` is allowed. The port is required. A path,
//! query, fragment, credentials, percent-encoding, whitespace, other host
//! names (including `*.localhost`, trailing dots and IDNA), integer, octal,
//! hexadecimal or shortened IPv4 forms, IPv4-mapped or -compatible IPv6
//! forms, zone ids, `0.0.0.0` and `::` are all rejected. The parser is our
//! own and does no normalisation, so the address that is checked is exactly
//! the address that is dialled.
//!
//! The rule is applied when the owner saves the endpoint and again before
//! every connection ([`LoopbackEndpoint::parse`] on the stored string), and
//! the connected socket's peer address is checked once more
//! ([`is_loopback_peer`]).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Why an endpoint was refused. The message is display-safe and never
/// echoes the value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    #[error("use http:// followed by a loopback address and a port, e.g. http://127.0.0.1:11434")]
    Scheme,
    #[error("the address may not contain credentials, a path, a query or a fragment")]
    Extra,
    #[error("only 127.0.0.1 (or another 127.x.y.z), [::1] or localhost are allowed")]
    NotLoopback,
    #[error("include the port, e.g. :11434")]
    MissingPort,
    #[error("the port must be a number from 1 to 65535")]
    BadPort,
    #[error("the address is empty or too long")]
    Length,
}

impl EndpointError {
    /// A stable code for logs and tests.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Scheme => "scheme",
            Self::Extra => "extra",
            Self::NotLoopback => "not_loopback",
            Self::MissingPort => "missing_port",
            Self::BadPort => "bad_port",
            Self::Length => "length",
        }
    }
}

/// The host part of an accepted endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoopbackHost {
    V4(Ipv4Addr),
    V6,
    Localhost,
}

/// A validated loopback endpoint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopbackEndpoint {
    host: LoopbackHost,
    port: u16,
}

/// Longest accepted endpoint string (the contract allows 100).
pub const MAX_ENDPOINT_LEN: usize = 100;

impl LoopbackEndpoint {
    /// Parses and checks `value`. See the module docs for the rules.
    pub fn parse(value: &str) -> Result<Self, EndpointError> {
        if value.is_empty() || value.len() > MAX_ENDPOINT_LEN {
            return Err(EndpointError::Length);
        }
        let Some(scheme_end) = value.find("://") else {
            return Err(EndpointError::Scheme);
        };
        if !value[..scheme_end].eq_ignore_ascii_case("http") {
            return Err(EndpointError::Scheme);
        }
        let rest = &value[scheme_end + 3..];
        if rest.chars().any(|c| {
            c.is_whitespace() || c.is_control() || matches!(c, '@' | '?' | '#' | '%' | '\\')
        }) || !rest.is_ascii()
        {
            return Err(EndpointError::Extra);
        }
        let authority = rest.strip_suffix('/').unwrap_or(rest);
        if authority.contains('/') {
            return Err(EndpointError::Extra);
        }
        let (host, port) = if let Some(inner) = authority.strip_prefix('[') {
            let Some(close) = inner.find(']') else {
                return Err(EndpointError::NotLoopback);
            };
            let literal = &inner[..close];
            let after = &inner[close + 1..];
            let ip: Ipv6Addr = literal.parse().map_err(|_| EndpointError::NotLoopback)?;
            // Exactly ::1. IPv4-mapped and IPv4-compatible forms of 127.0.0.1
            // are refused: they are spellings a naive check might wave
            // through and some stacks route differently.
            if ip != Ipv6Addr::LOCALHOST {
                return Err(EndpointError::NotLoopback);
            }
            let port = after.strip_prefix(':').ok_or(EndpointError::MissingPort)?;
            (LoopbackHost::V6, port)
        } else {
            let Some((host, port)) = authority.rsplit_once(':') else {
                return if authority.is_empty() {
                    Err(EndpointError::NotLoopback)
                } else if parse_host(authority).is_ok() {
                    Err(EndpointError::MissingPort)
                } else {
                    Err(EndpointError::NotLoopback)
                };
            };
            (parse_host(host)?, port)
        };
        Ok(Self {
            host,
            port: parse_port(port)?,
        })
    }

    pub const fn host(&self) -> LoopbackHost {
        self.host
    }

    pub const fn port(&self) -> u16 {
        self.port
    }

    /// The `Host` header value (and the authority of [`fmt::Display`]).
    pub fn authority(&self) -> String {
        match self.host {
            LoopbackHost::V4(ip) => format!("{ip}:{}", self.port),
            LoopbackHost::V6 => format!("[::1]:{}", self.port),
            LoopbackHost::Localhost => format!("localhost:{}", self.port),
        }
    }

    /// The socket addresses to try, in order. `localhost` is never looked
    /// up: it is IPv4 loopback, then IPv6 loopback.
    pub fn socket_addrs(&self) -> Vec<SocketAddr> {
        match self.host {
            LoopbackHost::V4(ip) => vec![SocketAddr::new(IpAddr::V4(ip), self.port)],
            LoopbackHost::V6 => vec![SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), self.port)],
            LoopbackHost::Localhost => vec![
                SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port),
                SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), self.port),
            ],
        }
    }
}

impl fmt::Display for LoopbackEndpoint {
    /// The canonical form that is stored: `http://<authority>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "http://{}", self.authority())
    }
}

fn parse_host(host: &str) -> Result<LoopbackHost, EndpointError> {
    if host.eq_ignore_ascii_case("localhost") {
        return Ok(LoopbackHost::Localhost);
    }
    let ip = parse_strict_ipv4(host).ok_or(EndpointError::NotLoopback)?;
    if ip.octets()[0] == 127 {
        Ok(LoopbackHost::V4(ip))
    } else {
        Err(EndpointError::NotLoopback)
    }
}

/// Four decimal octets, no leading zeros, no signs, nothing else. Rejects
/// `2130706433`, `0x7f.0.0.1`, `0177.0.0.1`, `127.1` and `127.0.0.1.`.
fn parse_strict_ipv4(host: &str) -> Option<Ipv4Addr> {
    let mut octets = [0u8; 4];
    let mut parts = host.split('.');
    for slot in &mut octets {
        let part = parts.next()?;
        if part.is_empty()
            || part.len() > 3
            || !part.bytes().all(|b| b.is_ascii_digit())
            || (part.len() > 1 && part.starts_with('0'))
        {
            return None;
        }
        *slot = part.parse().ok()?;
    }
    if parts.next().is_some() {
        return None;
    }
    Some(Ipv4Addr::from(octets))
}

fn parse_port(port: &str) -> Result<u16, EndpointError> {
    if port.is_empty() {
        return Err(EndpointError::MissingPort);
    }
    if port.len() > 5 || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(EndpointError::BadPort);
    }
    match port.parse::<u16>() {
        Ok(p) if p > 0 => Ok(p),
        _ => Err(EndpointError::BadPort),
    }
}

/// True when a connected peer is a loopback address (checked after every
/// connect, so a socket that somehow reached another host is dropped before
/// a byte is sent).
pub fn is_loopback_peer(addr: &SocketAddr) -> bool {
    match addr.ip() {
        IpAddr::V4(v4) => v4.is_loopback(),
        IpAddr::V6(v6) => v6 == Ipv6Addr::LOCALHOST,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::panic)]
    use super::*;

    fn ok(s: &str) -> String {
        LoopbackEndpoint::parse(s)
            .unwrap_or_else(|e| panic!("{s} refused: {e}"))
            .to_string()
    }

    fn err(s: &str) -> EndpointError {
        match LoopbackEndpoint::parse(s) {
            Ok(e) => panic!("{s} accepted as {e}"),
            Err(e) => e,
        }
    }

    #[test]
    fn loopback_forms_are_accepted_and_canonical() {
        assert_eq!(ok("http://127.0.0.1:11434"), "http://127.0.0.1:11434");
        assert_eq!(ok("http://127.0.0.1:11434/"), "http://127.0.0.1:11434");
        assert_eq!(ok("HTTP://127.0.0.1:11434"), "http://127.0.0.1:11434");
        assert_eq!(ok("http://127.8.9.10:1"), "http://127.8.9.10:1");
        assert_eq!(ok("http://[::1]:11434"), "http://[::1]:11434");
        assert_eq!(ok("http://[0:0:0:0:0:0:0:1]:8080"), "http://[::1]:8080");
        assert_eq!(ok("http://localhost:11434"), "http://localhost:11434");
        assert_eq!(ok("http://LocalHost:65535"), "http://localhost:65535");
    }

    #[test]
    fn other_hosts_are_refused() {
        for s in [
            "http://192.0.2.1:11434",
            "http://10.0.0.1:11434",
            "http://0.0.0.0:11434",
            "http://[::]:11434",
            "http://example.com:11434",
            "http://ollama.test:11434",
            "http://localhost.example.com:11434",
            "http://127.0.0.1.example.com:11434",
            "http://sub.localhost:11434",
            "http://localhost.:11434",
            "http://[2001:db8::1]:11434",
            "http://[fe80::1]:11434",
        ] {
            assert_eq!(err(s), EndpointError::NotLoopback, "{s}");
        }
    }

    #[test]
    fn numeric_tricks_are_refused() {
        for s in [
            // Integer, hexadecimal, octal and shortened IPv4 forms that
            // inet_aton or a WHATWG URL parser would turn into 127.0.0.1.
            "http://2130706433:11434",
            "http://0x7f000001:11434",
            "http://0x7f.0.0.1:11434",
            "http://0177.0.0.1:11434",
            "http://127.000.000.001:11434",
            "http://127.1:11434",
            "http://127.0.1:11434",
            "http://127.0.0.1.:11434",
            "http://127.0.0.256:11434",
            "http://+127.0.0.1:11434",
            // IPv4-mapped, IPv4-compatible, NAT64 and zone forms.
            "http://[::ffff:127.0.0.1]:11434",
            "http://[::ffff:7f00:1]:11434",
            "http://[::127.0.0.1]:11434",
            "http://[64:ff9b::7f00:1]:11434",
            "http://[::1%lo0]:11434",
            "http://[::1:11434",
        ] {
            let e = err(s);
            assert!(
                matches!(e, EndpointError::NotLoopback | EndpointError::Extra),
                "{s}: {e:?}"
            );
        }
    }

    #[test]
    fn everything_but_scheme_host_and_port_is_refused() {
        assert_eq!(err("https://127.0.0.1:11434"), EndpointError::Scheme);
        assert_eq!(err("ftp://127.0.0.1:11434"), EndpointError::Scheme);
        assert_eq!(err("127.0.0.1:11434"), EndpointError::Scheme);
        assert_eq!(err("//127.0.0.1:11434"), EndpointError::Scheme);
        assert_eq!(err("http://user:pw@127.0.0.1:11434"), EndpointError::Extra);
        assert_eq!(
            err("http://evil.test@127.0.0.1:11434"),
            EndpointError::Extra
        );
        assert_eq!(
            err("http://127.0.0.1:11434@evil.test"),
            EndpointError::Extra
        );
        assert_eq!(err("http://127.0.0.1:11434/api"), EndpointError::Extra);
        assert_eq!(err("http://127.0.0.1:11434//"), EndpointError::Extra);
        assert_eq!(err("http://127.0.0.1:11434?x=1"), EndpointError::Extra);
        assert_eq!(err("http://127.0.0.1:11434#x"), EndpointError::Extra);
        assert_eq!(err("http://127.0.0.1%2e:11434"), EndpointError::Extra);
        assert_eq!(err("http://127.0.0.1:11434\\x"), EndpointError::Extra);
        assert_eq!(err(" http://127.0.0.1:11434"), EndpointError::Scheme);
        assert_eq!(err("http://127.0.0.1:11434 "), EndpointError::Extra);
        assert_eq!(err("http://127.0.0.1:11434\n"), EndpointError::Extra);
        assert_eq!(err("http://ｌocalhost:11434"), EndpointError::Extra);
        assert_eq!(err("http://127.0.0.1"), EndpointError::MissingPort);
        assert_eq!(err("http://localhost"), EndpointError::MissingPort);
        assert_eq!(err("http://[::1]"), EndpointError::MissingPort);
        assert_eq!(err("http://127.0.0.1:"), EndpointError::MissingPort);
        assert_eq!(err("http://127.0.0.1:0"), EndpointError::BadPort);
        assert_eq!(err("http://127.0.0.1:65536"), EndpointError::BadPort);
        assert_eq!(err("http://127.0.0.1:+80"), EndpointError::BadPort);
        assert_eq!(err("http://127.0.0.1:0011434"), EndpointError::BadPort);
        assert_eq!(err("http://"), EndpointError::NotLoopback);
        assert_eq!(err(""), EndpointError::Length);
        assert_eq!(
            err(&format!("http://localhost:1/{}", "a".repeat(100))),
            EndpointError::Length
        );
    }

    #[test]
    fn localhost_is_never_resolved() {
        let e = LoopbackEndpoint::parse("http://localhost:4000").unwrap();
        assert_eq!(
            e.socket_addrs(),
            vec![
                "127.0.0.1:4000".parse::<SocketAddr>().unwrap(),
                "[::1]:4000".parse::<SocketAddr>().unwrap(),
            ]
        );
        assert_eq!(e.authority(), "localhost:4000");
    }

    #[test]
    fn peers_are_checked() {
        assert!(is_loopback_peer(&"127.0.0.1:1".parse().unwrap()));
        assert!(is_loopback_peer(&"127.3.2.1:1".parse().unwrap()));
        assert!(is_loopback_peer(&"[::1]:1".parse().unwrap()));
        assert!(!is_loopback_peer(&"[::ffff:127.0.0.1]:1".parse().unwrap()));
        assert!(!is_loopback_peer(&"192.0.2.1:1".parse().unwrap()));
        assert!(!is_loopback_peer(&"[2001:db8::1]:1".parse().unwrap()));
    }
}
