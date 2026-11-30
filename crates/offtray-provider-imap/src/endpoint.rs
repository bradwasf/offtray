//! Endpoint policy and SSRF defence. Runs before any connection is opened.
//!
//! - Ports: IMAP 993 (implicit TLS) or 143 (STARTTLS); SMTP 465 (implicit
//!   TLS) or 587 (STARTTLS). Port 25 is never allowed.
//! - Hosts: DNS names only by default. IP literals need the owner's
//!   private-network approval; non-canonical IPv4 spellings (decimal, hex,
//!   octal, shorthand) and IPv6 zone ids are always refused.
//! - Addresses: the name is resolved once and **every** returned address
//!   must be allowed. The connection then goes to a validated address while
//!   TLS is verified against the configured name, so DNS rebinding between
//!   check and connect cannot redirect it.
//! - `allow_private_network` (explicit owner approval) lifts the
//!   private-address rule (loopback, RFC 1918, CGNAT, link-local,
//!   unique-local) and the port restriction. Metadata, unspecified,
//!   multicast, broadcast, documentation and reserved addresses stay blocked,
//!   port 25 stays blocked, and TLS requirements never change.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use async_trait::async_trait;
use offtray_contracts::capabilities::{ServerEndpoint, TransportSecurity};
use offtray_contracts::provider::ProviderError;

/// Which protocol an endpoint is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointRole {
    Imap,
    Smtp,
}

/// Classification of an IP address.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AddressClass {
    Public,
    Loopback,
    Private,
    LinkLocal,
    UniqueLocal,
    /// RFC 6598 carrier-grade NAT.
    Shared,
    Multicast,
    Unspecified,
    Broadcast,
    Reserved,
    Documentation,
    /// Cloud instance metadata services.
    Metadata,
}

impl AddressClass {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Loopback => "loopback",
            Self::Private => "private",
            Self::LinkLocal => "link-local",
            Self::UniqueLocal => "unique-local",
            Self::Shared => "shared",
            Self::Multicast => "multicast",
            Self::Unspecified => "unspecified",
            Self::Broadcast => "broadcast",
            Self::Reserved => "reserved",
            Self::Documentation => "documentation",
            Self::Metadata => "metadata",
        }
    }

    /// Whether a connection to this class is allowed.
    pub const fn allowed(self, allow_private_network: bool) -> bool {
        match self {
            Self::Public => true,
            Self::Loopback | Self::Private | Self::LinkLocal | Self::UniqueLocal | Self::Shared => {
                allow_private_network
            }
            _ => false,
        }
    }
}

fn in_v4(ip: u32, base: [u8; 4], bits: u32) -> bool {
    let mask = if bits == 0 {
        0
    } else {
        u32::MAX << (32 - bits)
    };
    (ip & mask) == (u32::from(Ipv4Addr::from(base)) & mask)
}

pub fn classify_v4(ip: Ipv4Addr) -> AddressClass {
    use AddressClass as C;
    const RULES: &[([u8; 4], u32, AddressClass)] = &[
        ([169, 254, 169, 254], 32, C::Metadata), // AWS, GCP, Azure, OpenStack, ...
        ([100, 100, 100, 200], 32, C::Metadata), // Alibaba Cloud
        ([168, 63, 129, 16], 32, C::Metadata),   // Azure wire server
        ([192, 0, 0, 192], 32, C::Metadata),     // Oracle Cloud
        ([0, 0, 0, 0], 8, C::Unspecified),
        ([10, 0, 0, 0], 8, C::Private),
        ([100, 64, 0, 0], 10, C::Shared),
        ([127, 0, 0, 0], 8, C::Loopback),
        ([169, 254, 0, 0], 16, C::LinkLocal),
        ([172, 16, 0, 0], 12, C::Private),
        ([192, 0, 0, 0], 24, C::Reserved),
        ([192, 0, 2, 0], 24, C::Documentation),
        ([192, 88, 99, 0], 24, C::Reserved),
        ([192, 168, 0, 0], 16, C::Private),
        ([198, 18, 0, 0], 15, C::Reserved),
        ([198, 51, 100, 0], 24, C::Documentation),
        ([203, 0, 113, 0], 24, C::Documentation),
        ([224, 0, 0, 0], 4, C::Multicast),
        ([255, 255, 255, 255], 32, C::Broadcast),
        ([240, 0, 0, 0], 4, C::Reserved),
    ];
    let value = u32::from(ip);
    RULES
        .iter()
        .find(|(base, bits, _)| in_v4(value, *base, *bits))
        .map_or(C::Public, |(_, _, class)| *class)
}

fn in_v6(seg: &[u16; 8], prefix: &[u16], bits: u32) -> bool {
    let mut remaining = bits;
    for (i, s) in seg.iter().enumerate() {
        if remaining == 0 {
            break;
        }
        let take = remaining.min(16);
        let mask: u16 = if take == 16 {
            u16::MAX
        } else {
            u16::MAX << (16 - take)
        };
        let p = prefix.get(i).copied().unwrap_or(0);
        if s & mask != p & mask {
            return false;
        }
        remaining -= take;
    }
    true
}

fn embedded_v4(seg: &[u16; 8], at: usize) -> Ipv4Addr {
    let hi = seg.get(at).copied().unwrap_or(0);
    let lo = seg.get(at + 1).copied().unwrap_or(0);
    Ipv4Addr::from((u32::from(hi) << 16) | u32::from(lo))
}

pub fn classify_v6(ip: Ipv6Addr) -> AddressClass {
    use AddressClass as C;
    let seg = ip.segments();
    if ip.is_unspecified() {
        return C::Unspecified;
    }
    if ip.is_loopback() {
        return C::Loopback;
    }
    // IPv4-mapped ::ffff:0:0/96 and IPv4-compatible ::/96: judge the IPv4 part.
    if in_v6(&seg, &[0, 0, 0, 0, 0, 0xffff], 96) || in_v6(&seg, &[0, 0, 0, 0, 0, 0], 96) {
        return classify_v4(embedded_v4(&seg, 6));
    }
    // NAT64 well-known prefix 64:ff9b::/96 embeds an IPv4 address.
    if in_v6(&seg, &[0x64, 0xff9b, 0, 0, 0, 0], 96) {
        return classify_v4(embedded_v4(&seg, 6));
    }
    if in_v6(&seg, &[0x64, 0xff9b, 1], 48) {
        return C::Reserved; // local-use NAT64
    }
    // 6to4 2002::/16 embeds an IPv4 address.
    if in_v6(&seg, &[0x2002], 16) {
        return classify_v4(embedded_v4(&seg, 1));
    }
    if seg == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
        return C::Metadata; // AWS IMDS over IPv6
    }
    if in_v6(&seg, &[0xfe80], 10) {
        return C::LinkLocal;
    }
    if in_v6(&seg, &[0xfec0], 10) {
        return C::Private; // deprecated site-local
    }
    if in_v6(&seg, &[0xfc00], 7) {
        return C::UniqueLocal;
    }
    if in_v6(&seg, &[0xff00], 8) {
        return C::Multicast;
    }
    if in_v6(&seg, &[0x2001, 0x0db8], 32) || in_v6(&seg, &[0x3fff], 20) {
        return C::Documentation;
    }
    if in_v6(&seg, &[0x0100, 0, 0, 0], 64) {
        return C::Reserved; // discard-only
    }
    if in_v6(&seg, &[0x2001, 0], 32) {
        return C::Reserved; // Teredo
    }
    if in_v6(&seg, &[0x2001], 23) {
        return C::Reserved; // IETF protocol assignments
    }
    C::Public
}

pub fn classify(ip: IpAddr) -> AddressClass {
    match ip {
        IpAddr::V4(v4) => classify_v4(v4),
        IpAddr::V6(v6) => classify_v6(v6),
    }
}

fn policy_error(message: &str, diagnostic: &str) -> ProviderError {
    ProviderError::permanent(message).with_diagnostic(format!("policy:{diagnostic}"))
}

/// A normalized host: a DNS name (lower-case ASCII, no trailing dot) or an IP literal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Host {
    Name(String),
    Ip(IpAddr),
}

impl fmt::Display for Host {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(n) => f.write_str(n),
            Self::Ip(ip) => write!(f, "{ip}"),
        }
    }
}

fn is_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Like the WHATWG host parser: a last label that is a number (decimal,
/// `0x` hex or octal) makes the whole host an IPv4 address.
fn looks_numeric(label: &str) -> bool {
    let l = label.to_ascii_lowercase();
    if let Some(hex) = l.strip_prefix("0x") {
        return hex.bytes().all(|b| b.is_ascii_hexdigit());
    }
    !l.is_empty() && l.bytes().all(|b| b.is_ascii_digit())
}

/// Normalizes the configured host.
pub fn normalize_host(raw: &str) -> Result<Host, ProviderError> {
    let mut host = raw.trim().to_ascii_lowercase();
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = host[1..host.len() - 1].to_string();
    }
    if let Some(stripped) = host.strip_suffix('.') {
        host = stripped.to_string();
    }
    if host.contains('%') {
        return Err(policy_error(
            "Scoped IPv6 addresses are not allowed.",
            "zone-id",
        ));
    }
    if host.contains(':') {
        return host
            .parse::<Ipv6Addr>()
            .map(|ip| Host::Ip(IpAddr::V6(ip)))
            .map_err(|_| {
                policy_error("The server name is not a valid host name.", "invalid-host")
            });
    }
    if !host.is_ascii() {
        return Err(policy_error(
            "Enter the server name in its ASCII (punycode) form.",
            "non-ascii-host",
        ));
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.last().is_some_and(|l| looks_numeric(l)) {
        // Rust's parser accepts only the canonical dotted quad.
        return match host.parse::<Ipv4Addr>() {
            Ok(ip) if ip.to_string() == host => Ok(Host::Ip(IpAddr::V4(ip))),
            _ => Err(policy_error(
                "Non-standard IP address spellings are not allowed.",
                "ip-encoding",
            )),
        };
    }
    if host.len() > 253 || labels.len() < 2 || !labels.iter().all(|l| is_label(l)) {
        return Err(policy_error(
            "The server name is not a valid host name.",
            "invalid-host",
        ));
    }
    if host == "localhost" || host.ends_with(".localhost") {
        return Err(policy_error(
            "Local host names are not allowed.",
            "localhost",
        ));
    }
    Ok(Host::Name(host))
}

/// Validates port and transport security for a role.
pub fn check_port(
    endpoint: &ServerEndpoint,
    role: EndpointRole,
    allow_private_network: bool,
) -> Result<(), ProviderError> {
    if endpoint.port == 25 {
        return Err(policy_error(
            "Port 25 is not used for mail submission or access.",
            "port-25",
        ));
    }
    if endpoint.port == 0 {
        return Err(policy_error("The port is invalid.", "port"));
    }
    if allow_private_network {
        return Ok(());
    }
    let expected = match (role, endpoint.port) {
        (EndpointRole::Imap, 993) | (EndpointRole::Smtp, 465) => TransportSecurity::Tls,
        (EndpointRole::Imap, 143) | (EndpointRole::Smtp, 587) => TransportSecurity::Starttls,
        _ => {
            return Err(policy_error(
                match role {
                    EndpointRole::Imap => "IMAP must use port 993 (TLS) or 143 (STARTTLS).",
                    EndpointRole::Smtp => "SMTP must use port 465 (TLS) or 587 (STARTTLS).",
                },
                "port",
            ));
        }
    };
    if expected != endpoint.security {
        return Err(policy_error(
            "The port does not match the selected security mode.",
            "port-security",
        ));
    }
    Ok(())
}

/* --------------------------------------------------------------- resolver */

/// Why name resolution failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolveError {
    /// The name does not exist.
    NotFound,
    /// Resolution failed for now (network, server failure).
    Temporary,
}

/// Resolves a host name to all of its addresses. Injected in tests.
#[async_trait]
pub trait Resolver: Send + Sync + fmt::Debug {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError>;
}

/// The system resolver (`getaddrinfo` on Tokio's blocking pool).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl Resolver for SystemResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, ResolveError> {
        // getaddrinfo does not tell "no such name" from "try again" portably;
        // the engine retries transient failures with backoff.
        tokio::net::lookup_host((host, 0))
            .await
            .map(|addrs| addrs.map(|a| a.ip()).collect())
            .map_err(|_| ResolveError::Temporary)
    }
}

/// An endpoint that passed the policy, with the address to connect to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedEndpoint {
    /// Normalized configured host; TLS is verified against it.
    pub host: Host,
    pub port: u16,
    pub security: TransportSecurity,
    /// The validated address to connect to.
    pub addr: SocketAddr,
}

impl ValidatedEndpoint {
    pub fn tls_name(&self) -> String {
        self.host.to_string()
    }
}

/// Validates an endpoint and resolves it once to one allowed address.
/// Failures are `permanent` (policy, unknown name) or `transient` (DNS).
pub async fn resolve_endpoint(
    endpoint: &ServerEndpoint,
    role: EndpointRole,
    allow_private_network: bool,
    resolver: &dyn Resolver,
) -> Result<ValidatedEndpoint, ProviderError> {
    if endpoint.host.is_empty() || endpoint.host.len() > 253 {
        return Err(policy_error("The server name is invalid.", "invalid-host"));
    }
    check_port(endpoint, role, allow_private_network)?;
    let host = normalize_host(&endpoint.host)?;
    let addresses = match &host {
        Host::Ip(ip) => {
            if !allow_private_network {
                return Err(policy_error(
                    "IP addresses are only allowed for an approved private server.",
                    "ip-literal",
                ));
            }
            vec![*ip]
        }
        Host::Name(name) => match resolver.resolve(name).await {
            Ok(list) => list,
            Err(ResolveError::NotFound) => {
                return Err(
                    ProviderError::permanent("The server name could not be found.")
                        .with_diagnostic("dns:notfound"),
                );
            }
            Err(ResolveError::Temporary) => {
                return Err(
                    ProviderError::transient("The server name could not be resolved.")
                        .with_diagnostic("dns:error"),
                );
            }
        },
    };
    if addresses.is_empty() {
        return Err(
            ProviderError::permanent("The server name could not be found.")
                .with_diagnostic("dns:empty"),
        );
    }
    // Every address must pass: one bad answer taints the whole name.
    for ip in &addresses {
        let class = classify(canonical(*ip));
        if !class.allowed(allow_private_network) {
            let message = if matches!(
                class,
                AddressClass::Loopback
                    | AddressClass::Private
                    | AddressClass::LinkLocal
                    | AddressClass::UniqueLocal
                    | AddressClass::Shared
            ) {
                "The server address is on a private or local network."
            } else {
                "The server address is not allowed."
            };
            return Err(policy_error(
                message,
                &format!("address-{}", class.as_str()),
            ));
        }
    }
    // Prefer IPv4: more reliably reachable from home networks.
    let chosen = addresses
        .iter()
        .copied()
        .find(IpAddr::is_ipv4)
        .or_else(|| addresses.first().copied())
        .ok_or_else(|| policy_error("No usable address.", "dns-empty"))?;
    Ok(ValidatedEndpoint {
        host,
        port: endpoint.port,
        security: endpoint.security,
        addr: SocketAddr::new(canonical(chosen), endpoint.port),
    })
}

/// Unwraps IPv4-mapped IPv6 so the socket connects to the IPv4 address.
fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_public_addresses() {
        assert_eq!(
            classify(
                "8.8.8.8"
                    .parse()
                    .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
            ),
            AddressClass::Public
        );
        assert_eq!(
            classify(
                "2606:4700::6810:84e5"
                    .parse()
                    .unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED))
            ),
            AddressClass::Public
        );
    }
}
