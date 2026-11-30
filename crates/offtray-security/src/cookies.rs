//! The session cookie: `HttpOnly; SameSite=Strict; Path=/`, plus `Secure`
//! and the `__Host-` name on HTTPS origins. Never a `Domain` attribute.
//! Names come from the contract ([`SESSION_COOKIE`], [`SESSION_COOKIE_SECURE`]).

use std::fmt::Write as _;
use std::time::Duration;

use offtray_contracts::{SESSION_COOKIE, SESSION_COOKIE_SECURE};

use crate::secret::SecretString;

/// Longest accepted `Cookie` header (all lines together).
const MAX_COOKIE_HEADER: usize = 8192;
const MAX_VALUE_LEN: usize = 512;

/// `__Host-offtray_session` on HTTPS origins, `offtray_session` on loopback HTTP.
pub const fn session_cookie_name(secure: bool) -> &'static str {
    if secure {
        SESSION_COOKIE_SECURE
    } else {
        SESSION_COOKIE
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("cookie value must be 1-512 base64url characters")]
pub struct InvalidCookieValue;

fn is_cookie_value(v: &str) -> bool {
    (1..=MAX_VALUE_LEN).contains(&v.len())
        && v.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// A `Set-Cookie` value carrying the session token. `max_age` `None` makes a
/// browser-session cookie. The returned string contains the token: never log it.
pub fn build_session_cookie(
    value: &str,
    secure: bool,
    max_age: Option<Duration>,
) -> Result<SecretString, InvalidCookieValue> {
    if !is_cookie_value(value) {
        return Err(InvalidCookieValue);
    }
    let mut out = format!(
        "{}={value}; Path=/; HttpOnly; SameSite=Strict",
        session_cookie_name(secure)
    );
    if secure {
        out.push_str("; Secure");
    }
    if let Some(age) = max_age {
        let _ = write!(out, "; Max-Age={}", age.as_secs());
    }
    Ok(SecretString::new(out))
}

/// A `Set-Cookie` value that deletes the session cookie.
pub fn build_cleared_session_cookie(secure: bool) -> String {
    let mut out = format!(
        "{}=; Path=/; HttpOnly; SameSite=Strict",
        session_cookie_name(secure)
    );
    if secure {
        out.push_str("; Secure");
    }
    out.push_str("; Max-Age=0");
    out
}

/// Extracts the session token from the request's `Cookie` header lines
/// (HTTP/2 may split cookies over several lines). `None` when the cookie is
/// absent, malformed, or present more than once (cookie tossing).
pub fn read_session_cookie(cookie_headers: &[&str], secure: bool) -> Option<SecretString> {
    if cookie_headers.iter().map(|h| h.len()).sum::<usize>() > MAX_COOKIE_HEADER {
        return None;
    }
    let name = session_cookie_name(secure);
    let mut found: Option<&str> = None;
    for pair in cookie_headers.iter().flat_map(|h| h.split(';')) {
        let Some((k, v)) = pair.split_once('=') else {
            continue;
        };
        if k.trim() != name {
            continue;
        }
        if found.is_some() {
            return None;
        }
        found = Some(v.trim());
    }
    found.filter(|v| is_cookie_value(v)).map(SecretString::from)
}
