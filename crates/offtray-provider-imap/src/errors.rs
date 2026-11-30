//! Error classification. Every `ProviderError` carries a fixed, display-safe
//! message and a short diagnostic made of codes only (`imap:NO:LIMIT`,
//! `smtp:550`, `tls:cert-expired`, `policy:address-loopback`). Library
//! errors are never attached or formatted into messages: their text can echo
//! server responses, which may contain addresses or folder names.

use std::io;
use std::time::Duration;

use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::ProviderError;
use offtray_tls::TlsError;

/// Failure of one operation on an open connection.
#[derive(Debug)]
pub enum OpError {
    /// The connection is gone or unusable (reset, closed, unparseable data).
    Lost(&'static str),
    /// The operation did not finish within its timeout.
    Timeout,
    /// The caller cancelled.
    Cancelled,
    /// A definite failure; the connection is still usable.
    Provider(ProviderError),
}

impl From<ProviderError> for OpError {
    fn from(e: ProviderError) -> Self {
        Self::Provider(e)
    }
}

impl OpError {
    /// The connection must be dropped (its protocol state is unknown).
    pub const fn drops_connection(&self) -> bool {
        !matches!(self, Self::Provider(_))
    }

    /// A read-only operation may be retried once on a fresh connection.
    pub const fn retryable_read(&self) -> bool {
        matches!(self, Self::Lost(_))
    }

    pub fn into_provider(self) -> ProviderError {
        match self {
            Self::Lost(what) => ProviderError::transient(
                "The mail server could not be reached or the connection was interrupted.",
            )
            .with_diagnostic(format!("net:{what}")),
            Self::Timeout => ProviderError::transient("The mail server did not respond in time.")
                .with_diagnostic("timeout"),
            Self::Cancelled => ProviderError::cancelled(),
            Self::Provider(e) => e,
        }
    }
}

pub fn safe_message(category: ErrorCategory) -> &'static str {
    match category {
        ErrorCategory::Auth => "The server rejected the credentials.",
        ErrorCategory::Transient => {
            "The mail server could not be reached or the connection was interrupted."
        }
        ErrorCategory::RateLimited => "The mail server is limiting requests.",
        ErrorCategory::InvalidCursor => "Sync state is out of date.",
        ErrorCategory::Conflict => "The server state changed.",
        ErrorCategory::NotFound => "The item no longer exists on the server.",
        ErrorCategory::Unsupported => "The server does not support this operation.",
        ErrorCategory::Tls => "A secure connection could not be established.",
        ErrorCategory::Ambiguous => "The outcome is unknown.",
        ErrorCategory::Permanent => "The server refused the request.",
    }
}

fn make(category: ErrorCategory, diagnostic: String) -> ProviderError {
    ProviderError::new(category, safe_message(category)).with_diagnostic(diagnostic)
}

/// IMAP response codes (RFC 5530 and friends) and their categories.
const IMAP_CODES: &[(&str, ErrorCategory)] = &[
    ("AUTHENTICATIONFAILED", ErrorCategory::Auth),
    ("AUTHORIZATIONFAILED", ErrorCategory::Auth),
    ("EXPIRED", ErrorCategory::Auth),
    ("PRIVACYREQUIRED", ErrorCategory::Tls),
    ("LIMIT", ErrorCategory::RateLimited),
    ("UNAVAILABLE", ErrorCategory::Transient),
    ("INUSE", ErrorCategory::Transient),
    ("SERVERBUG", ErrorCategory::Transient),
    ("NONEXISTENT", ErrorCategory::NotFound),
    ("TRYCREATE", ErrorCategory::NotFound),
    ("OVERQUOTA", ErrorCategory::Permanent),
    ("NOPERM", ErrorCategory::Permanent),
    ("CANNOT", ErrorCategory::Permanent),
    ("ALREADYEXISTS", ErrorCategory::Conflict),
    ("CONTACTADMIN", ErrorCategory::Permanent),
];

/// Extracts a known response code from the text of a tagged NO/BAD
/// (only used for classification, never logged or displayed).
fn response_code(text: &str) -> Option<(&'static str, ErrorCategory)> {
    let upper = text.to_ascii_uppercase();
    IMAP_CODES.iter().copied().find(|(code, _)| {
        upper.contains(&format!("[{code}"))
            || upper.contains(&format!("SOME({code})"))
            || upper.contains(&format!("\"{code}\""))
    })
}

/// Microsoft-style throttling text: `Suggested Backoff Time: <ms> milliseconds`.
fn throttle_backoff(text: &str) -> Option<Duration> {
    let lower = text.to_ascii_lowercase();
    let idx = lower.find("suggested backoff time:")?;
    let digits: String = lower[idx + "suggested backoff time:".len()..]
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse::<u64>().ok().map(Duration::from_millis)
}

/// Classifies a tagged NO/BAD (or other completion) failure.
pub fn imap_status(status: &str, text: &str) -> OpError {
    if let Some(delay) = throttle_backoff(text) {
        return OpError::Provider(
            ProviderError::rate_limited(safe_message(ErrorCategory::RateLimited), Some(delay))
                .with_diagnostic("imap:THROTTLED"),
        );
    }
    if let Some((code, category)) = response_code(text) {
        let mut e = make(category, format!("imap:{status}:{code}"));
        if category == ErrorCategory::NotFound {
            "The folder no longer exists on the server.".clone_into(&mut e.message);
        }
        return OpError::Provider(e);
    }
    if status == "BAD" {
        return OpError::Provider(make(ErrorCategory::Permanent, "imap:BAD".to_owned()));
    }
    OpError::Provider(make(ErrorCategory::Transient, format!("imap:{status}")))
}

/// Classifies an `async-imap` error.
pub fn imap_error(error: async_imap::error::Error) -> OpError {
    use async_imap::error::Error as E;
    match error {
        E::No(text) => imap_status("NO", &text),
        E::Bad(text) => imap_status("BAD", &text),
        E::Io(io) => io_error(&io),
        E::ConnectionLost => OpError::Lost("closed"),
        E::Parse(_) => OpError::Lost("parse"),
        E::Validate(_) => OpError::Provider(
            ProviderError::permanent("A name contains characters that cannot be sent.")
                .with_diagnostic("imap:validate"),
        ),
        E::Append => OpError::Provider(make(ErrorCategory::Transient, "imap:append".to_owned())),
        _ => OpError::Lost("unknown"),
    }
}

pub fn io_error(error: &io::Error) -> OpError {
    OpError::Lost(match error.kind() {
        io::ErrorKind::ConnectionReset => "reset",
        io::ErrorKind::ConnectionAborted => "aborted",
        io::ErrorKind::UnexpectedEof => "eof",
        io::ErrorKind::BrokenPipe => "pipe",
        io::ErrorKind::TimedOut => "timeout",
        io::ErrorKind::InvalidData => "invalid-data",
        _ => "io",
    })
}

/// A TCP connect failure (before any TLS).
pub fn connect_error(error: &io::Error) -> ProviderError {
    let what = match error.kind() {
        io::ErrorKind::ConnectionRefused => "refused",
        io::ErrorKind::TimedOut => "timeout",
        io::ErrorKind::HostUnreachable => "host-unreachable",
        io::ErrorKind::NetworkUnreachable => "network-unreachable",
        _ => "connect",
    };
    ProviderError::transient(safe_message(ErrorCategory::Transient))
        .with_diagnostic(format!("net:{what}"))
}

/// A TLS handshake or configuration failure.
pub fn tls_error(error: &TlsError) -> ProviderError {
    if error.is_transport() {
        // The peer closed or reset the connection during the handshake.
        return ProviderError::transient(safe_message(ErrorCategory::Transient))
            .with_diagnostic(error.diagnostic());
    }
    let mut e = make(ErrorCategory::Tls, error.diagnostic());
    if matches!(error, TlsError::InvalidExtraCa) {
        e.category = ErrorCategory::Permanent;
        "The supplied CA certificate is not a valid PEM certificate.".clone_into(&mut e.message);
    }
    e
}

/// Category of a definitive SMTP reply.
pub fn smtp_reply(code: u16) -> ProviderError {
    let diagnostic = format!("smtp:{code}");
    match code {
        530 | 534 | 535 => make(ErrorCategory::Auth, diagnostic),
        400..=499 => ProviderError::transient("The mail server temporarily refused the message.")
            .with_diagnostic(diagnostic),
        _ => ProviderError::permanent("The mail server refused the message.")
            .with_diagnostic(diagnostic),
    }
}

#[cfg(test)]
#[allow(clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn classifies_response_codes() {
        let cases = [
            (
                "NO",
                "code: None, info: Some(\"[LIMIT] Too many requests\")",
                ErrorCategory::RateLimited,
            ),
            (
                "NO",
                "code: None, info: Some(\"[AUTHENTICATIONFAILED] nope\")",
                ErrorCategory::Auth,
            ),
            (
                "NO",
                "code: None, info: Some(\"[UNAVAILABLE] later\")",
                ErrorCategory::Transient,
            ),
            (
                "NO",
                "code: Some(TryCreate), info: None",
                ErrorCategory::NotFound,
            ),
            ("NO", "[NONEXISTENT] gone", ErrorCategory::NotFound),
            ("BAD", "whatever", ErrorCategory::Permanent),
            ("NO", "whatever", ErrorCategory::Transient),
        ];
        for (status, text, category) in cases {
            let OpError::Provider(e) = imap_status(status, text) else {
                panic!("expected provider error")
            };
            assert_eq!(e.category, category, "{text}");
            assert!(!e.message.contains("nope"));
        }
        let OpError::Provider(e) = imap_status(
            "BAD",
            "Request is throttled. Suggested Backoff Time: 20 milliseconds",
        ) else {
            panic!("expected provider error")
        };
        assert_eq!(e.category, ErrorCategory::RateLimited);
        assert_eq!(e.retry_after, Some(Duration::from_millis(20)));
    }

    #[test]
    fn smtp_reply_categories() {
        assert_eq!(smtp_reply(450).category, ErrorCategory::Transient);
        assert_eq!(smtp_reply(550).category, ErrorCategory::Permanent);
        assert_eq!(smtp_reply(535).category, ErrorCategory::Auth);
        assert_eq!(smtp_reply(554).diagnostic.as_deref(), Some("smtp:554"));
    }
}
