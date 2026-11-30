//! Validation of the owner's host configuration (`PUT /host`): the exact
//! HTTPS origins the server may be reached at and the WebAuthn relying-party
//! ID.
//!
//! Origins are normalised to the form browsers send in the `Origin` header
//! (lower case, no default port, no trailing slash) and must be bare:
//! `https://host[:port]` with nothing else. Hosts are ASCII DNS names
//! (internationalised names in their `xn--` form) or dotted-quad IPv4
//! addresses; IPv6 literals and loopback hosts are refused (loopback is
//! always allowed over plain HTTP and never needs registering).
//!
//! The relying-party ID must be a DNS name of at least two labels that
//! equals, or is a dot-separated suffix of, the host of **every** registered
//! origin. Whether it is a *registrable* suffix (not a public suffix such as
//! `ts.net`) is finally decided by the browser against the Public Suffix
//! List, which this crate does not embed; a public suffix here makes every
//! passkey ceremony fail in the browser, it cannot weaken anything.

use offtray_contracts::api::{HostConfig, ListenInfo};

/// At most this many registered origins (contract limit).
pub const MAX_ORIGINS: usize = 8;
/// Longest relying-party ID (contract limit).
pub const MAX_RP_ID_LEN: usize = 253;
const MAX_ORIGIN_LEN: usize = 300;

/// A registered `https://` origin in canonical form.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RegisteredOrigin {
    origin: String,
    host: String,
    /// `None` for the default port 443.
    port: Option<u16>,
}

impl RegisteredOrigin {
    /// `https://host[:port]`, exactly as a browser serializes it.
    pub fn as_str(&self) -> &str {
        &self.origin
    }

    pub fn host(&self) -> &str {
        &self.host
    }

    pub const fn port(&self) -> Option<u16> {
        self.port
    }

    /// `Host` header values that address this origin: `host` and `host:443`
    /// for the default port, `host:port` otherwise.
    pub fn host_header_values(&self) -> Vec<String> {
        match self.port {
            None => vec![self.host.clone(), format!("{}:443", self.host)],
            Some(p) => vec![format!("{}:{p}", self.host)],
        }
    }
}

/// A host configuration that passed [`validate_host_config`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ValidatedHostConfig {
    origins: Vec<RegisteredOrigin>,
    relying_party_id: Option<String>,
}

impl ValidatedHostConfig {
    /// Loopback only: no registered origin, no passkeys.
    pub fn loopback_only() -> Self {
        Self::default()
    }

    pub fn origins(&self) -> &[RegisteredOrigin] {
        &self.origins
    }

    pub fn relying_party_id(&self) -> Option<&str> {
        self.relying_party_id.as_deref()
    }

    /// Passkeys are offered only with an HTTPS origin and a relying-party ID.
    pub fn passkeys_available(&self) -> bool {
        self.relying_party_id.is_some() && !self.origins.is_empty()
    }

    /// The contract view (`GET /host`).
    pub fn to_contract(&self, listen: ListenInfo) -> HostConfig {
        HostConfig {
            origins: self.origins.iter().map(|o| o.origin.clone()).collect(),
            relying_party_id: self.relying_party_id.clone(),
            listen,
        }
    }

    /// Re-validates a stored contract value.
    pub fn from_contract(config: &HostConfig) -> Result<Self, HostConfigError> {
        validate_host_config(&config.origins, config.relying_party_id.as_deref())
    }
}

/// Why a host configuration was refused. [`Self::field`] is the JSON path
/// of the offending value for a `validation_failed` error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostConfigError {
    #[error("at most {MAX_ORIGINS} origins can be registered")]
    TooManyOrigins,
    #[error("origin {index}: {reason}")]
    InvalidOrigin { index: usize, reason: &'static str },
    #[error("origin {index} is listed twice")]
    DuplicateOrigin { index: usize },
    #[error("relying-party ID: {0}")]
    InvalidRpId(&'static str),
    #[error("a relying-party ID needs at least one registered HTTPS origin")]
    RpIdWithoutOrigins,
    #[error("origin {index}: its host is not the relying-party ID or a subdomain of it")]
    RpIdNotSuffix { index: usize },
}

impl HostConfigError {
    pub fn field(&self) -> String {
        match self {
            Self::TooManyOrigins => "origins".to_owned(),
            Self::InvalidOrigin { index, .. }
            | Self::DuplicateOrigin { index }
            | Self::RpIdNotSuffix { index } => format!("origins/{index}"),
            Self::InvalidRpId(_) | Self::RpIdWithoutOrigins => "relyingPartyId".to_owned(),
        }
    }
}

/// Validates and normalises `origins` and `relying_party_id`.
pub fn validate_host_config(
    origins: &[String],
    relying_party_id: Option<&str>,
) -> Result<ValidatedHostConfig, HostConfigError> {
    if origins.len() > MAX_ORIGINS {
        return Err(HostConfigError::TooManyOrigins);
    }
    let mut parsed: Vec<RegisteredOrigin> = Vec::with_capacity(origins.len());
    for (index, raw) in origins.iter().enumerate() {
        let o = parse_https_origin(raw)
            .map_err(|reason| HostConfigError::InvalidOrigin { index, reason })?;
        if parsed.iter().any(|p| p.origin == o.origin) {
            return Err(HostConfigError::DuplicateOrigin { index });
        }
        parsed.push(o);
    }
    let rp = match relying_party_id {
        None => None,
        Some(raw) => {
            let rp = parse_rp_id(raw).map_err(HostConfigError::InvalidRpId)?;
            if parsed.is_empty() {
                return Err(HostConfigError::RpIdWithoutOrigins);
            }
            for (index, o) in parsed.iter().enumerate() {
                if !host_within_rp_id(&o.host, &rp) {
                    return Err(HostConfigError::RpIdNotSuffix { index });
                }
            }
            Some(rp)
        }
    };
    Ok(ValidatedHostConfig {
        origins: parsed,
        relying_party_id: rp,
    })
}

/// True when changing the relying-party ID from `current` to `proposed`
/// invalidates passkeys registered under `current` (they are bound to it).
pub fn rp_id_change_invalidates_passkeys(current: Option<&str>, proposed: Option<&str>) -> bool {
    match (current, proposed) {
        (None, _) => false,
        (Some(c), Some(p)) => !c.eq_ignore_ascii_case(p),
        (Some(_), None) => true,
    }
}

/// Parses one owner-supplied origin into canonical form.
pub fn parse_https_origin(input: &str) -> Result<RegisteredOrigin, &'static str> {
    if input.len() > MAX_ORIGIN_LEN {
        return Err("too long");
    }
    if !input.is_ascii() {
        return Err("must be ASCII (use the xn-- form of internationalised names)");
    }
    let lower = input.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("https://") else {
        return Err("must start with https://");
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.bytes().any(|b| {
        matches!(b, b'/' | b'?' | b'#' | b'@' | b'\\' | b'%')
            || b.is_ascii_whitespace()
            || b.is_ascii_control()
    }) {
        return Err("must be a bare origin: no path, query, fragment or credentials");
    }
    if rest.starts_with('[') {
        return Err("IPv6 literals are not supported");
    }
    let (host, port) = match rest.split_once(':') {
        None => (rest, None),
        Some((h, p)) => (h, Some(parse_port(p).ok_or("invalid port")?)),
    };
    let port = port.filter(|p| *p != 443);
    if !(is_dns_name(host) || is_ipv4(host)) {
        return Err("invalid host name");
    }
    if is_loopback_host(host) {
        return Err("loopback is always allowed and must not be registered");
    }
    let origin = match port {
        None => format!("https://{host}"),
        Some(p) => format!("https://{host}:{p}"),
    };
    Ok(RegisteredOrigin {
        origin,
        host: host.to_owned(),
        port,
    })
}

fn parse_rp_id(input: &str) -> Result<String, &'static str> {
    if input.is_empty() || input.len() > MAX_RP_ID_LEN {
        return Err("must be 1-253 characters");
    }
    if !input.is_ascii() {
        return Err("must be ASCII (use the xn-- form of internationalised names)");
    }
    let rp = input.to_ascii_lowercase();
    if is_ipv4(&rp) || !is_dns_name(&rp) {
        return Err("must be a DNS name (not an address, URL or origin)");
    }
    if !rp.contains('.') {
        return Err("must have at least two labels");
    }
    if is_loopback_host(&rp) {
        return Err("must not be a loopback name");
    }
    Ok(rp)
}

/// `host` equals `rp_id` or ends with `.` + `rp_id`.
fn host_within_rp_id(host: &str, rp_id: &str) -> bool {
    host == rp_id
        || host
            .strip_suffix(rp_id)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn parse_port(p: &str) -> Option<u16> {
    if p.is_empty() || p.len() > 5 || p.starts_with('0') || !p.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    p.parse::<u16>().ok().filter(|n| *n != 0)
}

/// Lower-case LDH DNS name: labels of 1-63 characters of `[a-z0-9-]` not
/// starting or ending with `-`, at most 253 characters, no trailing dot, and
/// a last label that is not all digits.
pub(crate) fn is_dns_name(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    let ok = labels.iter().all(|l| {
        (1..=63).contains(&l.len())
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    });
    ok && labels
        .last()
        .is_some_and(|l| !l.bytes().all(|b| b.is_ascii_digit()))
}

/// Canonical dotted-quad IPv4 (no leading zeros, each part 0-255).
pub(crate) fn is_ipv4(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            (1..=3).contains(&p.len())
                && p.bytes().all(|b| b.is_ascii_digit())
                && (p.len() == 1 || !p.starts_with('0'))
                && p.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

fn is_loopback_host(host: &str) -> bool {
    host == "localhost"
        || host.ends_with(".localhost")
        || (is_ipv4(host) && (host.starts_with("127.") || host == "0.0.0.0"))
}
