//! After `ready`: `GET /healthz`, then `POST /api/v1/auth/desktop/exchange`
//! with the per-launch bootstrap secret, from Rust (never from the page).
//! The session cookie is taken from `Set-Cookie`, checked, and handed to the
//! app to install in the webview's cookie store. The per-session token
//! (`SessionInfo.csrfToken`) is kept beside it: the server requires it in the
//! `x-csrf-token` header of every session route (the cookie alone does not
//! authenticate), and the app hands it to the web UI in the main frame as
//! `window.__OFFTRAY_SHELL__.sessionToken`. Neither is ever logged or
//! written anywhere.

use std::time::Duration;

use offtray_ipc::BootstrapSecret;
use reqwest::header::{CONTENT_TYPE, ORIGIN, SET_COOKIE};
use zeroize::Zeroizing;

use crate::origin::{Origin, Scheme};

pub const HEALTH_PATH: &str = "/healthz";
pub const EXCHANGE_PATH: &str = "/api/v1/auth/desktop/exchange";
pub const SESSION_PATH: &str = "/api/v1/auth/session";
/// Session cookie on loopback HTTP; HTTPS origins use the `__Host-` name.
pub const SESSION_COOKIE: &str = "offtray_session";
pub const SESSION_COOKIE_SECURE: &str = "__Host-offtray_session";
const MAX_BODY: usize = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HandshakeError {
    #[error("health check failed: {0}")]
    Health(String),
    #[error("session exchange failed: {0}")]
    Exchange(String),
    #[error("session exchange returned no usable session cookie")]
    NoSessionCookie,
    #[error("session exchange returned invalid session info")]
    InvalidSessionInfo,
}

/// Retain the validated server header in zeroizing memory. The webview must
/// receive the server's actual Secure attribute, including its absence on
/// loopback HTTP. Wry serializes an explicit false as "FALSE", which
/// Foundation interprets as Secure because the property is present.
#[derive(Clone)]
pub struct SessionCookie {
    origin: Origin,
    header: Zeroizing<String>,
}

impl SessionCookie {
    /// Only the window for the original exchange may receive this cookie.
    /// Borrow the header rather than retaining a second copy of its value.
    pub fn for_origin(&self, origin: &Origin) -> Option<cookie::Cookie<'_>> {
        if origin != &self.origin {
            return None;
        }
        let mut cookie = cookie::Cookie::parse(self.header.as_str()).ok()?;
        // WebKit needs an explicit host. Keep the desktop grant session-only
        // even when the server supplies a browser lifetime.
        cookie.set_domain(self.origin.host());
        cookie.set_path("/");
        cookie.set_same_site(cookie::SameSite::Strict);
        cookie.set_max_age(None);
        cookie.unset_expires();
        Some(cookie)
    }
}

impl std::fmt::Debug for SessionCookie {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionCookie(<redacted>)")
    }
}

/// The per-session token from `SessionInfo.csrfToken`: memory only, never
/// logged (`Debug` hides it). Restricted to the URL-safe/base64 alphabet so it
/// can only ever be a plain string wherever it is embedded.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionToken(Zeroizing<String>);

impl SessionToken {
    pub const MAX_LEN: usize = 512;

    pub fn new(value: &str) -> Option<Self> {
        let ok = !value.is_empty()
            && value.len() <= Self::MAX_LEN
            && value.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || matches!(b, b'-' | b'_' | b'.' | b'~' | b'+' | b'/' | b'=')
            });
        ok.then(|| Self(Zeroizing::new(value.to_owned())))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }
}

impl std::fmt::Debug for SessionToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionToken(<redacted>)")
    }
}

/// The parts of `SessionInfo` the shell uses (the token is kept separately).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionSummary {
    pub kind: String,
    pub server_version: String,
    pub api_version: String,
    pub demo: bool,
}

#[derive(Debug, Clone)]
pub struct SessionGrant {
    pub cookie: SessionCookie,
    /// `x-csrf-token` for every session route; also given to the web UI.
    pub token: SessionToken,
    pub summary: SessionSummary,
}

/// `{"status":"ok"}` and nothing else.
pub fn is_healthy(status: u16, body: &[u8]) -> bool {
    status == 200
        && serde_json::from_slice::<serde_json::Value>(body)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .is_some_and(|o| o.len() == 1 && o.get("status").and_then(|s| s.as_str()) == Some("ok"))
}

/// Picks the session cookie out of `Set-Cookie` headers and checks that it
/// is scoped to exactly the origin's host.
pub fn parse_session_cookie<'a>(
    headers: impl IntoIterator<Item = &'a str>,
    origin: &Origin,
) -> Option<SessionCookie> {
    let (expected, secure) = match origin.scheme() {
        Scheme::Https => (SESSION_COOKIE_SECURE, Some(true)),
        // Host mode connects only to the IPv4 listener from ready.origin.
        Scheme::Http if origin.host() == "127.0.0.1" && origin.port() != 0 => {
            (SESSION_COOKIE, None)
        }
        Scheme::Http => return None,
    };
    for header in headers {
        let Ok(c) = cookie::Cookie::parse(header) else {
            continue;
        };
        if c.name() == expected
            && !c.value().is_empty()
            && c.value().len() <= 4096
            && c.domain().is_none()
            && (c.path() == Some("/") || (secure.is_none() && c.path().is_none()))
            && c.partitioned().is_none()
            && c.http_only() == Some(true)
            && c.secure() == secure
        {
            return Some(SessionCookie {
                origin: origin.clone(),
                header: Zeroizing::new(header.to_owned()),
            });
        }
    }
    None
}

pub fn parse_session_summary(body: &[u8]) -> Option<SessionSummary> {
    parse_session(body).map(|(summary, _)| summary)
}

/// The desktop `SessionInfo` of the exchange: summary and session token.
pub fn parse_session(body: &[u8]) -> Option<(SessionSummary, SessionToken)> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let o = v.as_object()?;
    let s = |k: &str| o.get(k).and_then(serde_json::Value::as_str);
    if s("kind")? != "desktop" || s("sessionId").is_none() {
        return None;
    }
    let token = SessionToken::new(s("csrfToken")?)?;
    let summary = SessionSummary {
        kind: "desktop".into(),
        server_version: s("serverVersion")?
            .chars()
            .filter(|c| !c.is_control())
            .take(64)
            .collect(),
        api_version: s("apiVersion")?
            .chars()
            .filter(|c| !c.is_control())
            .take(16)
            .collect(),
        demo: o.get("demo")?.as_bool()?,
    };
    Some((summary, token))
}

async fn read_capped(mut resp: reqwest::Response) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if body.len() + chunk.len() > MAX_BODY {
            return Err("response too large".into());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// `GET /healthz`, retried a few times while the listener settles.
pub async fn check_health(client: &reqwest::Client, origin: &Origin) -> Result<(), HandshakeError> {
    let url = origin
        .join(HEALTH_PATH)
        .ok_or_else(|| HandshakeError::Health("bad origin".into()))?;
    let mut last = String::from("no response");
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        match client.get(url.clone()).send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                match read_capped(resp).await {
                    Ok(body) if is_healthy(status, &body) => return Ok(()),
                    Ok(_) => last = format!("unexpected response (HTTP {status})"),
                    Err(e) => last = e,
                }
            }
            Err(e) => {
                last = if e.is_timeout() {
                    "timed out".into()
                } else {
                    "connection failed".into()
                }
            }
        }
    }
    Err(HandshakeError::Health(last))
}

/// `POST /api/v1/auth/desktop/exchange`.
pub async fn exchange(
    client: &reqwest::Client,
    origin: &Origin,
    secret: &BootstrapSecret,
    device_name: &str,
) -> Result<SessionGrant, HandshakeError> {
    let url = origin
        .join(EXCHANGE_PATH)
        .ok_or_else(|| HandshakeError::Exchange("bad origin".into()))?;
    let device: String = device_name.chars().take(64).collect();
    let body = Zeroizing::new(
        serde_json::to_vec(&serde_json::json!({
            "bootstrapSecret": secret.as_str(),
            "deviceName": device,
        }))
        .map_err(|_| HandshakeError::Exchange("encode".into()))?,
    );
    let resp = client
        .post(url)
        .header(CONTENT_TYPE, "application/json")
        .header(ORIGIN, origin.serialized())
        .body(body.to_vec())
        .send()
        .await
        .map_err(|e| {
            HandshakeError::Exchange(if e.is_timeout() {
                "timed out".into()
            } else {
                "connection failed".into()
            })
        })?;
    let status = resp.status().as_u16();
    if status != 200 {
        return Err(HandshakeError::Exchange(format!("HTTP {status}")));
    }
    let set_cookies = resp
        .headers()
        .get_all(SET_COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok());
    let cookie =
        parse_session_cookie(set_cookies, origin).ok_or(HandshakeError::NoSessionCookie)?;
    let body = Zeroizing::new(read_capped(resp).await.map_err(HandshakeError::Exchange)?);
    let (summary, token) = parse_session(&body).ok_or(HandshakeError::InvalidSessionInfo)?;
    Ok(SessionGrant {
        cookie,
        token,
        summary,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn loopback() -> Origin {
        Origin::trusted_loopback("http://127.0.0.1:4100", 4100).unwrap()
    }

    #[test]
    fn health_body_is_exact() {
        assert!(is_healthy(200, br#"{"status":"ok"}"#));
        assert!(!is_healthy(500, br#"{"status":"ok"}"#));
        assert!(!is_healthy(200, br#"{"status":"ok","x":1}"#));
        assert!(!is_healthy(200, br#"{"status":"degraded"}"#));
        assert!(!is_healthy(200, b"ok"));
    }

    #[test]
    fn cookie_matrix() {
        let o = loopback();
        let ok = parse_session_cookie(
            ["offtray_session=abc; Path=/; HttpOnly; SameSite=Strict"],
            &o,
        )
        .unwrap();
        let cookie = ok.for_origin(&o).unwrap();
        assert_eq!(cookie.name_value(), ("offtray_session", "abc"));
        assert_eq!(cookie.domain(), Some("127.0.0.1"));
        assert_eq!(cookie.path(), Some("/"));
        assert!(!format!("{ok:?}").contains("abc"));
        let rejected = [
            "other=abc; Path=/; HttpOnly",
            "offtray_session=; Path=/; HttpOnly",
            "offtray_session=abc; Path=/",
            "offtray_session=abc; Path=/; HttpOnly; Domain=evil.example",
            "offtray_session=abc; Path=/; HttpOnly; Domain=127.0.0.1",
            "offtray_session=abc; Path=/api; HttpOnly",
            "offtray_session=abc; Path=/; HttpOnly; Secure",
            "offtray_session=abc; Path=/; HttpOnly; Partitioned",
            "__Host-offtray_session=abc; Path=/; HttpOnly; Secure",
        ];
        for h in rejected {
            assert!(parse_session_cookie([h], &o).is_none(), "{h}");
        }
        // Picks the right one among several.
        assert!(parse_session_cookie(["a=b", "offtray_session=x; HttpOnly"], &o).is_some());
        let https = Origin::parse("https://mail.example.com").unwrap();
        assert!(
            parse_session_cookie(
                ["__Host-offtray_session=abc; Path=/; HttpOnly; Secure"],
                &https
            )
            .is_some()
        );
        assert!(
            parse_session_cookie(["__Host-offtray_session=abc; Path=/; HttpOnly"], &https)
                .is_none()
        );
        for header in [
            "__Host-offtray_session=abc; HttpOnly; Secure",
            "__Host-offtray_session=abc; Path=/; HttpOnly; Secure; Domain=mail.example.com",
        ] {
            assert!(parse_session_cookie([header], &https).is_none());
        }
        assert!(
            parse_session_cookie(["offtray_session=abc; Path=/; HttpOnly; Secure"], &https)
                .is_none()
        );
    }

    #[test]
    fn desktop_cookie_is_bound_to_the_exchange_origin() {
        let header = "offtray_session=abc; Path=/; HttpOnly; SameSite=Strict";
        let session = parse_session_cookie([header], &loopback()).unwrap();
        for url in [
            "http://mail.example.test:4100",
            "http://localhost:4100",
            "http://127.0.0.2:4100",
            "http://127.0.0.1:0",
            "https://127.0.0.1:4100",
        ] {
            let origin = Origin::parse(url).unwrap();
            assert!(parse_session_cookie([header], &origin).is_none());
            assert!(session.for_origin(&origin).is_none());
        }
        let other_port = Origin::parse("http://127.0.0.1:4101").unwrap();
        assert!(session.for_origin(&other_port).is_none());
    }

    #[test]
    fn session_summary() {
        let body = br#"{"sessionId":"s","deviceName":"This Mac","kind":"desktop","csrfToken":"t","expiresAt":"2099-01-01T00:00:00.000Z","serverVersion":"1.0","apiVersion":"v1","mode":"desktop-host","demo":false}"#;
        let s = parse_session_summary(body).unwrap();
        assert_eq!(
            (s.server_version.as_str(), s.api_version.as_str(), s.demo),
            ("1.0", "v1", false)
        );
        assert!(parse_session_summary(br#"{"kind":"browser","csrfToken":"t","sessionId":"s","serverVersion":"1","apiVersion":"v1","demo":false}"#).is_none());
        assert!(parse_session_summary(b"[]").is_none());
        let (_, token) = parse_session(body).unwrap();
        assert_eq!(token.as_str(), "t");
        assert_eq!(format!("{token:?}"), "SessionToken(<redacted>)");
        // A token that is not a plain token string is refused.
        for bad in ["", "a\"b", "a b", "<script>", "\u{2028}"] {
            assert!(SessionToken::new(bad).is_none(), "{bad}");
        }
        assert!(SessionToken::new(&"a".repeat(513)).is_none());
        let no_token = br#"{"sessionId":"s","kind":"desktop","serverVersion":"1","apiVersion":"v1","demo":false}"#;
        assert!(parse_session(no_token).is_none());
    }
}
