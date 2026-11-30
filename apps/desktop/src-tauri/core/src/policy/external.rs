//! Which URLs may ever leave the app for the system browser or mail client,
//! and when (user activation, rate limit).

use std::time::{Duration, Instant};

use url::Url;

/// Schemes that may be handed to another application.
pub const ALLOWED_SCHEMES: [&str; 3] = ["http", "https", "mailto"];
/// Upper bound in UTF-16 code units, as the contract's `open_external.url`.
pub const MAX_LENGTH: usize = 8192;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    TooLong,
    ForbiddenScheme,
    Malformed,
    CredentialsInUrl,
}

/// Unicode format characters (category Cf) that can disguise a URL
/// (bidirectional overrides, zero-width characters, tags, soft hyphen).
pub fn is_format_char(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// True if `s` contains whitespace, control or format characters.
pub fn has_invisible_or_control(s: &str) -> bool {
    s.chars()
        .any(|c| c.is_whitespace() || c.is_control() || is_format_char(c))
}

/// Validates a URL string before it is handed to another application. The
/// raw string is checked first: parsing would silently percent-encode
/// spaces and bidi overrides and hide them.
pub fn validate(raw: &str) -> Result<Url, Rejection> {
    if raw.encode_utf16().count() > MAX_LENGTH {
        return Err(Rejection::TooLong);
    }
    if has_invisible_or_control(raw) {
        return Err(Rejection::Malformed);
    }
    let url = Url::parse(raw).map_err(|_| Rejection::Malformed)?;
    if !ALLOWED_SCHEMES.contains(&url.scheme()) {
        return Err(Rejection::ForbiddenScheme);
    }
    match url.scheme() {
        "http" | "https" => {
            if url.host_str().is_none_or(str::is_empty) {
                return Err(Rejection::Malformed);
            }
            // `https://bank.example@evil.example/` style links are refused.
            if !url.username().is_empty() || url.password().is_some() {
                return Err(Rejection::CredentialsInUrl);
            }
        }
        _ => {
            // mailto: needs an address part and no authority.
            if url.path().is_empty() || url.host().is_some() || raw.starts_with("mailto://") {
                return Err(Rejection::Malformed);
            }
        }
    }
    Ok(url)
}

/// Browsers grant "transient user activation" for a few seconds after a real
/// click or key press. The app applies the same idea, based on native input
/// events (which page scripts cannot synthesise), to anything that leaves
/// the app.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UserActivation {
    last_input: Option<Instant>,
}

impl UserActivation {
    pub const WINDOW: Duration = Duration::from_secs(5);

    pub fn record(&mut self, at: Instant) {
        self.last_input = Some(at);
    }

    pub fn is_active(&self, now: Instant) -> bool {
        self.last_input
            .is_some_and(|last| now >= last && now.duration_since(last) <= Self::WINDOW)
    }
}

/// Rate limit for opening external URLs, so a misbehaving page cannot spray
/// the browser even inside an activation window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExternalOpenGate {
    last_open: Option<Instant>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateVerdict {
    Permit,
    NoUserActivation,
    RateLimited,
}

impl ExternalOpenGate {
    pub const MIN_INTERVAL: Duration = Duration::from_secs(1);

    pub fn evaluate(&mut self, now: Instant, activation: &UserActivation) -> GateVerdict {
        if !activation.is_active(now) {
            return GateVerdict::NoUserActivation;
        }
        if self
            .last_open
            .is_some_and(|last| now.saturating_duration_since(last) < Self::MIN_INTERVAL)
        {
            return GateVerdict::RateLimited;
        }
        self.last_open = Some(now);
        GateVerdict::Permit
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn accepts_plain_links() {
        for ok in [
            "https://example.com",
            "http://example.com/a?b=c#d",
            "mailto:a@example.com",
            "mailto:a@example.com?subject=x",
            "https://xn--bcher-kva.example/",
        ] {
            assert!(validate(ok).is_ok(), "{ok}");
        }
    }

    #[test]
    fn rejects_dangerous_links() {
        let bad: [(&str, Rejection); 12] = [
            ("javascript:alert(1)", Rejection::ForbiddenScheme),
            ("file:///etc/hosts", Rejection::ForbiddenScheme),
            ("data:,x", Rejection::ForbiddenScheme),
            ("ftp://example.com", Rejection::ForbiddenScheme),
            ("x-callback://x", Rejection::ForbiddenScheme),
            ("blob:https://example.com/x", Rejection::ForbiddenScheme),
            ("https://u:p@example.com", Rejection::CredentialsInUrl),
            (
                "https://example.com@evil.example",
                Rejection::CredentialsInUrl,
            ),
            ("https://", Rejection::Malformed),
            ("mailto:", Rejection::Malformed),
            ("mailto://example.com", Rejection::Malformed),
            ("relative/path", Rejection::Malformed),
        ];
        for (s, reason) in bad {
            assert_eq!(validate(s).err(), Some(reason), "{s}");
        }
        let long = format!("https://example.com/{}", "a".repeat(8200));
        assert_eq!(validate(&long).err(), Some(Rejection::TooLong));
        for s in [
            "https://example.com/a b",
            "https://example.com/\u{202E}fdp.exe",
            "https://example.com/\n",
            " https://example.com",
            "https://exa\u{200B}mple.com/",
            "https://example.com/\u{2066}x",
            "https://example.com/\u{00AD}",
        ] {
            assert_eq!(validate(s).err(), Some(Rejection::Malformed), "{s:?}");
        }
    }

    #[test]
    fn activation_and_rate_limit() {
        let t0 = Instant::now();
        let at = |s: f64| t0 + Duration::from_secs_f64(s);
        let mut activation = UserActivation::default();
        assert!(!activation.is_active(at(100.0)));
        activation.record(at(100.0));
        assert!(activation.is_active(at(100.0)));
        assert!(activation.is_active(at(105.0)));
        assert!(!activation.is_active(at(105.1)));
        assert!(!activation.is_active(at(99.0)), "clock went backwards");

        let mut gate = ExternalOpenGate::default();
        assert_eq!(gate.evaluate(at(101.0), &activation), GateVerdict::Permit);
        assert_eq!(
            gate.evaluate(at(101.5), &activation),
            GateVerdict::RateLimited
        );
        assert_eq!(gate.evaluate(at(102.1), &activation), GateVerdict::Permit);
        assert_eq!(
            gate.evaluate(at(110.0), &activation),
            GateVerdict::NoUserActivation
        );
    }
}
