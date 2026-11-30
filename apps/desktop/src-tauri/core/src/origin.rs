//! Web origins (scheme, host, port) and the strict check of `ready.origin`.

use std::fmt;
use std::net::IpAddr;

use url::{Host, Url};

/// An `http`/`https` origin with an explicit port. URLs that carry
/// credentials have no usable origin here and are treated as foreign.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct Origin {
    scheme: Scheme,
    host: String,
    port: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Scheme {
    Http,
    Https,
}

impl Scheme {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
    fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }
}

impl Origin {
    /// The origin of `url`, if it is an `http(s)` URL with a host and no
    /// credentials.
    pub fn of(url: &Url) -> Option<Self> {
        let scheme = match url.scheme() {
            "http" => Scheme::Http,
            "https" => Scheme::Https,
            _ => return None,
        };
        if !url.username().is_empty() || url.password().is_some() {
            return None;
        }
        let host = match url.host()? {
            Host::Domain(d) if !d.is_empty() => d.to_ascii_lowercase(),
            Host::Domain(_) => return None,
            Host::Ipv4(ip) => ip.to_string(),
            Host::Ipv6(ip) => format!("[{ip}]"),
        };
        let port = url.port_or_known_default()?;
        Some(Self { scheme, host, port })
    }

    /// Parses `s` and returns its origin.
    pub fn parse(s: &str) -> Option<Self> {
        Url::parse(s).ok().as_ref().and_then(Self::of)
    }

    pub fn scheme(&self) -> Scheme {
        self.scheme
    }

    /// Host as it appears in a URL (IPv6 in brackets), lowercase ASCII.
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    /// `scheme://host[:port]`, the port omitted when it is the default.
    pub fn serialized(&self) -> String {
        if self.port == self.scheme.default_port() {
            format!("{}://{}", self.scheme.as_str(), self.host)
        } else {
            format!("{}://{}:{}", self.scheme.as_str(), self.host, self.port)
        }
    }

    /// The root URL (`serialized` plus `/`), which the app loads.
    pub fn root_url(&self) -> Url {
        // An origin built by `of` always re-parses; fall back to a URL that
        // matches nothing rather than panicking.
        Url::parse(&format!("{}/", self.serialized()))
            .unwrap_or_else(|_| Url::parse("about:blank").unwrap_or_else(|_| unreachable!()))
    }

    /// An absolute URL at this origin for `path` (which must start with `/`).
    pub fn join(&self, path: &str) -> Option<Url> {
        if !path.starts_with('/') || path.starts_with("//") {
            return None;
        }
        let url = Url::parse(&format!("{}{path}", self.serialized())).ok()?;
        self.matches(&url).then_some(url)
    }

    /// True when `url` belongs to exactly this origin.
    pub fn matches(&self, url: &Url) -> bool {
        Self::of(url).as_ref() == Some(self)
    }

    /// Loopback host: `localhost`, `127.0.0.0/8` or `::1`.
    pub fn is_loopback(&self) -> bool {
        if self.host == "localhost" {
            return true;
        }
        let bare = self.host.trim_start_matches('[').trim_end_matches(']');
        bare.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
    }

    /// Validates the `ready.origin` reported by the server. Only the exact
    /// string `http://127.0.0.1:<port>` (optionally with a trailing `/`) on
    /// the port the server reported is trusted. Anything else (`localhost`,
    /// IPv6, another port, a path, credentials, percent-encoding tricks) is
    /// treated as a broken server, never followed.
    pub fn trusted_loopback(reported: &str, expected_port: u16) -> Option<Self> {
        if expected_port == 0 {
            return None;
        }
        let exact = format!("http://127.0.0.1:{expected_port}");
        (reported == exact || reported.strip_suffix('/') == Some(exact.as_str())).then(|| Self {
            scheme: Scheme::Http,
            host: "127.0.0.1".into(),
            port: expected_port,
        })
    }

    /// A pattern string for Tauri's remote capability scope matching exactly
    /// this origin (any path).
    pub fn capability_pattern(&self) -> String {
        self.serialized()
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialized())
    }
}

impl fmt::Debug for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Origin({})", self.serialized())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn trusted() -> Origin {
        Origin::trusted_loopback("http://127.0.0.1:48123", 48123).unwrap()
    }

    #[test]
    fn trusted_loopback_is_strict() {
        assert_eq!(
            Origin::trusted_loopback("http://127.0.0.1:4100", 4100).map(|o| o.serialized()),
            Some("http://127.0.0.1:4100".into())
        );
        assert!(Origin::trusted_loopback("http://127.0.0.1:4100/", 4100).is_some());
        let rejected = [
            "http://127.0.0.1:4101",
            "http://localhost:4100",
            "http://[::1]:4100",
            "https://127.0.0.1:4100",
            "http://127.0.0.2:4100",
            "http://127.0.0.1.:4100",
            "http://user@127.0.0.1:4100",
            "http://127.0.0.1:4100/app",
            "http://127.0.0.1:4100?x",
            "http://127.0.0.1:4100#x",
            "http://127.0.0.1",
            "http://evil.example:4100",
            "http://127.0.0.1:4100@evil.example",
            "file:///",
            "http://127%2E0.0.1:4100",
            "HTTP://127.0.0.1:4100",
            "http://127.0.0.1:04100",
            " http://127.0.0.1:4100",
            "",
        ];
        for s in rejected {
            assert!(Origin::trusted_loopback(s, 4100).is_none(), "{s}");
        }
        assert!(Origin::trusted_loopback("http://127.0.0.1:0", 0).is_none());
    }

    #[test]
    fn matching() {
        let o = trusted();
        let m = |s: &str| o.matches(&Url::parse(s).unwrap());
        assert!(m("http://127.0.0.1:48123/inbox?x=1#y"));
        assert!(m("HTTP://127.0.0.1:48123/"));
        assert!(!m("http://127.0.0.1:48124/"));
        assert!(!m("http://localhost:48123/"));
        assert!(!m("https://127.0.0.1:48123/"));
        assert!(!m("http://u:p@127.0.0.1:48123/"));
        assert!(!m("about:blank"));
        assert!(!m("blob:http://127.0.0.1:48123/uuid"));
        assert_eq!(
            Origin::parse("https://Example.COM:443/x")
                .unwrap()
                .serialized(),
            "https://example.com"
        );
        assert_eq!(
            Origin::parse("https://mail.example.com:8443")
                .unwrap()
                .serialized(),
            "https://mail.example.com:8443"
        );
        assert_eq!(
            Origin::parse("http://[::1]:8080/").unwrap().serialized(),
            "http://[::1]:8080"
        );
        assert!(Origin::parse("ftp://example.com").is_none());
    }

    #[test]
    fn loopback_and_join() {
        for s in [
            "http://localhost:1",
            "http://127.0.0.1:2",
            "http://127.9.9.9",
            "http://[::1]:3",
        ] {
            assert!(Origin::parse(s).unwrap().is_loopback(), "{s}");
        }
        for s in [
            "https://example.com",
            "http://192.0.2.2",
            "http://localhost.example.com",
        ] {
            assert!(!Origin::parse(s).unwrap().is_loopback(), "{s}");
        }
        let o = trusted();
        assert_eq!(
            o.join("/api/v1/meta").unwrap().as_str(),
            "http://127.0.0.1:48123/api/v1/meta"
        );
        assert!(o.join("//evil.example/x").is_none());
        assert!(o.join("x").is_none());
        assert_eq!(o.root_url().as_str(), "http://127.0.0.1:48123/");
    }
}
