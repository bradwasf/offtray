//! Classification of Gmail API and OAuth error responses. Messages are fixed
//! and display-safe; diagnostics are `http:<status>:<reason>` or
//! `oauth:<error>` with the reason reduced to `[A-Za-z0-9_]` (Google's
//! reason codes). Response text is never copied into errors or logs.

use std::time::{Duration, UNIX_EPOCH};

use hyper::header::{HeaderMap, RETRY_AFTER};
use offtray_contracts::Instant;
use offtray_contracts::provider::ProviderError;
use serde_json::Value;

/// How a 404 is reported.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NotFoundAs {
    NotFound,
    /// `history.list`: the start history id is too old.
    InvalidCursor,
}

/// Reduces a provider-supplied code to a short safe token.
pub(crate) fn safe_code(code: &str) -> String {
    code.chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .take(48)
        .collect()
}

/// The longest provider `Retry-After` honoured. A larger value (a faulty
/// edge or proxy answering `Retry-After: 86400`) would otherwise hold every
/// request of the account, sends included, for a day; the engine retries
/// again after at most this long.
pub(crate) const MAX_RETRY_AFTER: Duration = Duration::from_mins(15);

/// `Retry-After` as delta seconds or an HTTP date, at most [`MAX_RETRY_AFTER`].
/// An HTTP date is measured from `now`, the injected clock's time.
pub(crate) fn retry_after(headers: &HeaderMap, now: Instant) -> Option<Duration> {
    let value = headers.get(RETRY_AFTER)?.to_str().ok()?.trim();
    let d = if let Ok(secs) = value.parse::<u64>() {
        Duration::from_secs(secs)
    } else {
        let at = httpdate::parse_http_date(value).ok()?;
        let at_ms = at
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        let wait_ms = u64::try_from(at_ms.saturating_sub(now.as_millis())).unwrap_or(0);
        Duration::from_millis(wait_ms)
    };
    Some(d.min(MAX_RETRY_AFTER))
}

/// The first `reason` of a Google error body (`error.errors[].reason`, then
/// `error.details[].reason`, then `error.status`).
pub(crate) fn google_reason(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    let error = v.get("error")?;
    let from_errors = error
        .get("errors")
        .and_then(Value::as_array)
        .and_then(|a| a.iter().find_map(|e| e.get("reason")?.as_str()));
    let from_details = || {
        error
            .get("details")
            .and_then(Value::as_array)
            .and_then(|a| a.iter().find_map(|e| e.get("reason")?.as_str()))
    };
    let from_status = || error.get("status").and_then(Value::as_str);
    from_errors
        .or_else(from_details)
        .or_else(from_status)
        .map(safe_code)
        .filter(|r| !r.is_empty())
}

const RATE_REASONS: [&str; 6] = [
    "rateLimitExceeded",
    "userRateLimitExceeded",
    "dailyLimitExceeded",
    "quotaExceeded",
    "RATE_LIMIT_EXCEEDED",
    "RESOURCE_EXHAUSTED",
];

const SCOPE_REASONS: [&str; 3] = [
    "insufficientPermissions",
    "ACCESS_TOKEN_SCOPE_INSUFFICIENT",
    "authError",
];

const API_DISABLED_REASONS: [&str; 3] = ["accessNotConfigured", "SERVICE_DISABLED", "API_DISABLED"];

/// Maps a non-success Gmail API response.
pub(crate) fn api_error(
    status: u16,
    headers: &HeaderMap,
    body: &[u8],
    not_found: NotFoundAs,
    now: Instant,
) -> ProviderError {
    let reason = google_reason(body);
    let diag = match &reason {
        Some(r) => format!("http:{status}:{r}"),
        None => format!("http:{status}"),
    };
    let is = |set: &[&str]| reason.as_deref().is_some_and(|r| set.contains(&r));
    let e = match status {
        300..=399 => {
            ProviderError::permanent("Google answered with a redirect, which is never followed.")
        }
        401 => ProviderError::auth(
            "Google no longer accepts this account's authorization. Sign in to Google again.",
        ),
        403 if is(&RATE_REASONS) => ProviderError::rate_limited(
            "Gmail is limiting requests for this account.",
            retry_after(headers, now),
        ),
        403 if reason.as_deref() == Some("domainPolicy") => ProviderError::permanent(
            "The Google Workspace administrator does not allow this app to access Gmail.",
        ),
        403 if is(&SCOPE_REASONS) => ProviderError::auth(
            "The authorization does not include Gmail access. Sign in to Google again and allow access to Gmail.",
        ),
        403 if is(&API_DISABLED_REASONS) => ProviderError::permanent(
            "The Gmail API is not enabled in the Google Cloud project of the OAuth client.",
        ),
        404 if not_found == NotFoundAs::InvalidCursor => ProviderError::invalid_cursor(
            "Gmail no longer has the change history; a full sync is needed.",
        ),
        404 => ProviderError::not_found("The item no longer exists in Gmail."),
        409 | 412 => ProviderError::conflict("The Gmail state changed."),
        429 => ProviderError::rate_limited(
            "Gmail is limiting requests for this account.",
            retry_after(headers, now),
        ),
        500..=599 => ProviderError::transient("Gmail is temporarily unavailable."),
        _ => ProviderError::permanent("Gmail refused the request."),
    };
    e.with_diagnostic(diag)
}

/// Maps an error of the OAuth token endpoint (`{"error": "...", "error_description": "..."}`).
pub(crate) fn oauth_error(
    status: u16,
    headers: &HeaderMap,
    body: &[u8],
    now: Instant,
) -> ProviderError {
    let parsed: Option<Value> = serde_json::from_slice(body).ok();
    let code = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(Value::as_str)
        .map_or_default(safe_code);
    let subtype = parsed
        .as_ref()
        .and_then(|v| v.get("error_subtype"))
        .and_then(Value::as_str)
        .map(safe_code);
    let diag = match (&subtype, code.is_empty()) {
        (Some(s), false) => format!("oauth:{status}:{code}:{s}"),
        (None, false) => format!("oauth:{status}:{code}"),
        _ => format!("oauth:{status}"),
    };
    let e = match code.as_str() {
        "invalid_grant" => ProviderError::auth(
            "Google rejected the stored authorization (revoked, expired or replaced). Sign in to Google again.",
        ),
        "invalid_client" | "unauthorized_client" => ProviderError::auth(
            "Google rejected the OAuth client ID or secret. Check the client in your Google Cloud project and sign in again.",
        ),
        "admin_policy_enforced" => ProviderError::permanent(
            "The Google Workspace administrator does not allow this app to access Gmail.",
        ),
        "org_internal" | "access_denied" => {
            ProviderError::permanent("Google refused the authorization for this account.")
        }
        _ => match status {
            429 => ProviderError::rate_limited(
                "Google is limiting sign-in requests.",
                retry_after(headers, now),
            ),
            500..=599 => ProviderError::transient("Google sign-in is temporarily unavailable."),
            300..=399 => ProviderError::permanent(
                "Google answered with a redirect, which is never followed.",
            ),
            _ => ProviderError::permanent("Google refused the sign-in request."),
        },
    };
    e.with_diagnostic(diag)
}

#[cfg(test)]
mod tests {
    use offtray_contracts::ErrorCategory;

    use super::*;

    /// A fixed injected time (2027-01-15T08:00:00Z), far from the test
    /// machine's clock.
    const NOW_MS: u64 = 1_800_000_000_000;
    #[allow(clippy::cast_possible_wrap)]
    const NOW: Instant = match Instant::from_millis(NOW_MS as i64) {
        Ok(at) => at,
        Err(_) => Instant::UNIX_EPOCH,
    };

    /// An HTTP date `offset_secs` from [`NOW`].
    #[allow(clippy::unwrap_used)]
    fn http_date(offset_secs: i64) -> hyper::header::HeaderValue {
        let now = UNIX_EPOCH + Duration::from_millis(NOW_MS);
        let offset = Duration::from_secs(offset_secs.unsigned_abs());
        let at = if offset_secs < 0 {
            now - offset
        } else {
            now + offset
        };
        hyper::header::HeaderValue::from_str(&httpdate::fmt_http_date(at)).unwrap()
    }

    #[test]
    fn retry_after_is_capped_and_measured_from_the_injected_clock() {
        let mut h = HeaderMap::new();
        h.insert(
            RETRY_AFTER,
            hyper::header::HeaderValue::from_static("86400"),
        );
        assert_eq!(retry_after(&h, NOW), Some(MAX_RETRY_AFTER));
        h.insert(RETRY_AFTER, http_date(48 * 3600));
        assert_eq!(retry_after(&h, NOW), Some(MAX_RETRY_AFTER));
        // 90 s after the injected time, whatever the system clock says.
        h.insert(RETRY_AFTER, http_date(90));
        assert_eq!(retry_after(&h, NOW), Some(Duration::from_secs(90)));
        h.insert(RETRY_AFTER, http_date(-90));
        assert_eq!(retry_after(&h, NOW), Some(Duration::ZERO));
        h.insert(RETRY_AFTER, hyper::header::HeaderValue::from_static("7"));
        assert_eq!(retry_after(&h, NOW), Some(Duration::from_secs(7)));
    }

    fn body(reason: &str) -> Vec<u8> {
        format!(r#"{{"error":{{"code":403,"message":"x","errors":[{{"reason":"{reason}","domain":"usageLimits"}}]}}}}"#)
            .into_bytes()
    }

    #[test]
    fn maps_statuses_and_reasons() {
        let mut h = HeaderMap::new();
        h.insert(
            RETRY_AFTER,
            "7".parse()
                .unwrap_or_else(|_| hyper::header::HeaderValue::from_static("7")),
        );
        let cases: [(u16, &str, ErrorCategory); 11] = [
            (401, "authError", ErrorCategory::Auth),
            (403, "userRateLimitExceeded", ErrorCategory::RateLimited),
            (403, "rateLimitExceeded", ErrorCategory::RateLimited),
            (403, "dailyLimitExceeded", ErrorCategory::RateLimited),
            (403, "domainPolicy", ErrorCategory::Permanent),
            (403, "insufficientPermissions", ErrorCategory::Auth),
            (403, "accessNotConfigured", ErrorCategory::Permanent),
            (404, "notFound", ErrorCategory::NotFound),
            (429, "rateLimitExceeded", ErrorCategory::RateLimited),
            (503, "backendError", ErrorCategory::Transient),
            (400, "badRequest", ErrorCategory::Permanent),
        ];
        for (status, reason, category) in cases {
            let e = api_error(status, &h, &body(reason), NotFoundAs::NotFound, NOW);
            assert_eq!(e.category, category, "{status} {reason}");
            assert_eq!(
                e.diagnostic.as_deref(),
                Some(format!("http:{status}:{reason}").as_str())
            );
        }
        let e = api_error(429, &h, b"", NotFoundAs::NotFound, NOW);
        assert_eq!(e.retry_after, Some(Duration::from_secs(7)));
        let e = api_error(404, &h, b"", NotFoundAs::InvalidCursor, NOW);
        assert_eq!(e.category, ErrorCategory::InvalidCursor);
        let e = api_error(302, &h, b"", NotFoundAs::NotFound, NOW);
        assert_eq!(e.category, ErrorCategory::Permanent);
    }

    #[test]
    fn reasons_are_sanitised() {
        assert_eq!(safe_code("bad reason<script>"), "badreasonscript");
        let e = oauth_error(
            400,
            &HeaderMap::new(),
            br#"{"error":"invalid_grant","error_subtype":"invalid_rapt"}"#,
            NOW,
        );
        assert_eq!(e.category, ErrorCategory::Auth);
        assert_eq!(
            e.diagnostic.as_deref(),
            Some("oauth:400:invalid_grant:invalid_rapt")
        );
    }
}
