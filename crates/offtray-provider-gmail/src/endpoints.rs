//! Google endpoints. In production they are the constants below; nothing a
//! provider response or a user supplies is ever used as a request target.
//! Tests can point them at a local fake only through the `test-endpoints`
//! feature (plain HTTP is allowed only towards loopback addresses).

use std::fmt;
use std::net::SocketAddr;

/// Host of Google's OAuth consent page.
pub const ACCOUNTS_HOST: &str = "accounts.google.com";
/// Host of Google's OAuth token and revocation endpoints.
pub const OAUTH2_HOST: &str = "oauth2.googleapis.com";
/// Host of the Gmail API.
pub const GMAIL_HOST: &str = "gmail.googleapis.com";

pub(crate) const AUTH_PATH: &str = "/o/oauth2/v2/auth";
pub(crate) const TOKEN_PATH: &str = "/token";
pub(crate) const REVOKE_PATH: &str = "/revoke";
pub(crate) const API_PREFIX: &str = "/gmail/v1/users/me";

/// One scheme + host + port the adapter talks to.
#[derive(Clone, PartialEq, Eq)]
pub struct Origin {
    pub(crate) tls: bool,
    pub(crate) host: String,
    pub(crate) port: u16,
    /// Connect here instead of resolving `host` (tests only).
    pub(crate) connect_to: Option<SocketAddr>,
}

impl fmt::Debug for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}://{}:{}",
            if self.tls { "https" } else { "http" },
            self.host,
            self.port
        )
    }
}

impl Origin {
    const fn https(host: String) -> Self {
        Self {
            tls: true,
            host,
            port: 443,
            connect_to: None,
        }
    }

    /// `Host` header value.
    pub(crate) fn authority(&self) -> String {
        let default = if self.tls { 443 } else { 80 };
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        if self.port == default {
            host
        } else {
            format!("{host}:{}", self.port)
        }
    }

    /// `scheme://authority`, for building the consent URL.
    pub(crate) fn base_url(&self) -> String {
        format!(
            "{}://{}",
            if self.tls { "https" } else { "http" },
            self.authority()
        )
    }

    /// Connection-pool key.
    pub(crate) fn key(&self) -> String {
        format!("{self:?}")
    }
}

/// The three Google origins (consent page, token/revoke, Gmail API) and the
/// trust configuration used for them.
#[derive(Clone, PartialEq, Eq)]
pub struct GoogleEndpoints {
    pub(crate) accounts: Origin,
    pub(crate) oauth2: Origin,
    pub(crate) gmail: Origin,
    /// Extra CA (tests only); production trusts the operating system roots.
    pub(crate) extra_ca_pem: Option<String>,
}

impl fmt::Debug for GoogleEndpoints {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GoogleEndpoints")
            .field("accounts", &self.accounts)
            .field("oauth2", &self.oauth2)
            .field("gmail", &self.gmail)
            .field("extra_ca", &self.extra_ca_pem.is_some())
            .finish()
    }
}

impl Default for GoogleEndpoints {
    fn default() -> Self {
        Self::google()
    }
}

impl GoogleEndpoints {
    /// Google's production endpoints (HTTPS, port 443, OS trust roots).
    pub fn google() -> Self {
        Self {
            accounts: Origin::https(ACCOUNTS_HOST.to_owned()),
            oauth2: Origin::https(OAUTH2_HOST.to_owned()),
            gmail: Origin::https(GMAIL_HOST.to_owned()),
            extra_ca_pem: None,
        }
    }

    /// True for the production configuration.
    pub fn is_google(&self) -> bool {
        *self == Self::google()
    }
}

/// A test origin (feature `test-endpoints`).
#[cfg(feature = "test-endpoints")]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestOrigin(Origin);

#[cfg(feature = "test-endpoints")]
impl TestOrigin {
    /// Plain HTTP to a loopback address. Anything else is refused.
    pub fn plain(addr: SocketAddr) -> Result<Self, String> {
        if !addr.ip().is_loopback() {
            return Err("plain HTTP test origins must be loopback addresses".to_owned());
        }
        Ok(Self(Origin {
            tls: false,
            host: addr.ip().to_string(),
            port: addr.port(),
            connect_to: Some(addr),
        }))
    }

    /// HTTPS to `addr`, verifying the certificate against `host`.
    pub fn tls(host: &str, addr: SocketAddr) -> Self {
        Self(Origin {
            tls: true,
            host: host.to_owned(),
            port: addr.port(),
            connect_to: Some(addr),
        })
    }
}

#[cfg(feature = "test-endpoints")]
impl GoogleEndpoints {
    /// Endpoints for tests: each origin separately, plus a CA to trust.
    pub fn for_tests(
        accounts: TestOrigin,
        oauth2: TestOrigin,
        gmail: TestOrigin,
        extra_ca_pem: Option<String>,
    ) -> Self {
        Self {
            accounts: accounts.0,
            oauth2: oauth2.0,
            gmail: gmail.0,
            extra_ca_pem,
        }
    }

    /// Every origin on one plain-HTTP loopback fake.
    pub fn plain_loopback(addr: SocketAddr) -> Result<Self, String> {
        let o = TestOrigin::plain(addr)?;
        Ok(Self::for_tests(o.clone(), o.clone(), o, None))
    }

    /// Every origin on one HTTPS fake whose certificate names `host`.
    pub fn tls_fake(host: &str, addr: SocketAddr, ca_pem: Option<&str>) -> Self {
        let o = TestOrigin::tls(host, addr);
        Self::for_tests(o.clone(), o.clone(), o, ca_pem.map(str::to_owned))
    }
}
