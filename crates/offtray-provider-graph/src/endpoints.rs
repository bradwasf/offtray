//! Microsoft endpoints. In production they are the constants below; nothing
//! a provider response or a user supplies is ever used as a request target
//! except Graph's own `@odata.nextLink` / `@odata.deltaLink`, and those are
//! followed only after their origin and path are checked against the Graph
//! origin configured here (see `link_target` in `api.rs`). Tests can point the endpoints
//! at a local fake only through the `test-endpoints` feature (plain HTTP is
//! allowed only towards loopback addresses).

use std::fmt;
use std::net::SocketAddr;

/// Host of the Microsoft identity platform (authorize and token endpoints).
pub const LOGIN_HOST: &str = "login.microsoftonline.com";
/// Host of Microsoft Graph.
pub const GRAPH_HOST: &str = "graph.microsoft.com";

/// Version prefix of every Graph path.
pub(crate) const GRAPH_VERSION: &str = "/v1.0";
/// Prefix of the signed-in user's resources.
pub(crate) const API_PREFIX: &str = "/v1.0/me";

/// `/{tenant}/oauth2/v2.0/authorize`.
pub(crate) fn authorize_path(tenant: &str) -> String {
    format!("/{tenant}/oauth2/v2.0/authorize")
}

/// `/{tenant}/oauth2/v2.0/token`.
pub(crate) fn token_path(tenant: &str) -> String {
    format!("/{tenant}/oauth2/v2.0/token")
}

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

    pub(crate) const fn scheme(&self) -> &'static str {
        if self.tls { "https" } else { "http" }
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
        format!("{}://{}", self.scheme(), self.authority())
    }

    /// Connection-pool key.
    pub(crate) fn key(&self) -> String {
        format!("{self:?}")
    }
}

/// The two Microsoft origins (identity platform, Graph) and the trust
/// configuration used for them.
#[derive(Clone, PartialEq, Eq)]
pub struct MicrosoftEndpoints {
    pub(crate) login: Origin,
    pub(crate) graph: Origin,
    /// Extra CA (tests only); production trusts the operating system roots.
    pub(crate) extra_ca_pem: Option<String>,
}

impl fmt::Debug for MicrosoftEndpoints {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MicrosoftEndpoints")
            .field("login", &self.login)
            .field("graph", &self.graph)
            .field("extra_ca", &self.extra_ca_pem.is_some())
            .finish()
    }
}

impl Default for MicrosoftEndpoints {
    fn default() -> Self {
        Self::microsoft()
    }
}

impl MicrosoftEndpoints {
    /// Microsoft's global-cloud endpoints (HTTPS, port 443, OS trust roots).
    pub fn microsoft() -> Self {
        Self {
            login: Origin::https(LOGIN_HOST.to_owned()),
            graph: Origin::https(GRAPH_HOST.to_owned()),
            extra_ca_pem: None,
        }
    }

    /// True for the production configuration.
    pub fn is_microsoft(&self) -> bool {
        *self == Self::microsoft()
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
impl MicrosoftEndpoints {
    /// Endpoints for tests: each origin separately, plus a CA to trust.
    pub fn for_tests(login: TestOrigin, graph: TestOrigin, extra_ca_pem: Option<String>) -> Self {
        Self {
            login: login.0,
            graph: graph.0,
            extra_ca_pem,
        }
    }

    /// Both origins on one plain-HTTP loopback fake.
    pub fn plain_loopback(addr: SocketAddr) -> Result<Self, String> {
        let o = TestOrigin::plain(addr)?;
        Ok(Self::for_tests(o.clone(), o, None))
    }

    /// Both origins on one HTTPS fake whose certificate names `host`.
    pub fn tls_fake(host: &str, addr: SocketAddr, ca_pem: Option<&str>) -> Self {
        let o = TestOrigin::tls(host, addr);
        Self::for_tests(o.clone(), o, ca_pem.map(str::to_owned))
    }
}
