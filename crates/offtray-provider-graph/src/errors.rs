//! Classification of Microsoft Graph and identity-platform error responses.
//! Messages are fixed and display-safe; diagnostics are
//! `http:<status>:<code>` or `oauth:<status>:<error>:AADSTS<n>` with codes
//! reduced to `[A-Za-z0-9_]`. Response text (`message`,
//! `error_description`) is never copied into errors or logs.

use std::time::{Duration, UNIX_EPOCH};

use hyper::header::{HeaderMap, RETRY_AFTER};
use offtray_contracts::Instant;
use offtray_contracts::provider::ProviderError;
use serde_json::Value;

/// What kind of call failed, for status codes whose meaning depends on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CallKind {
    Normal,
    /// A delta query: `410` and sync-state errors mean the cursor expired.
    Delta,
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

/// `error.code` of a Graph error body.
pub(crate) fn graph_code(body: &[u8]) -> Option<String> {
    let v: Value = serde_json::from_slice(body).ok()?;
    v.get("error")?
        .get("code")?
        .as_str()
        .map(safe_code)
        .filter(|c| !c.is_empty())
}

const SYNC_STATE_CODES: [&str; 4] = [
    "SyncStateNotFound",
    "SyncStateInvalid",
    "resyncRequired",
    "ErrorInvalidSyncStateData",
];

const NO_REST_CODES: [&str; 3] = [
    "MailboxNotEnabledForRESTAPI",
    "MailboxNotSupportedForRESTAPI",
    "ErrorMailboxNotEnabledForRESTAPI",
];

const ACCESS_CODES: [&str; 4] = [
    "ErrorAccessDenied",
    "AccessDenied",
    "Authorization_RequestDenied",
    "ErrorInsufficientPermissionsInAccessToken",
];

fn throttled(headers: &HeaderMap, now: Instant) -> ProviderError {
    ProviderError::rate_limited(
        "Microsoft is limiting requests for this mailbox.",
        retry_after(headers, now),
    )
}

/// Maps a non-success Graph response.
pub(crate) fn api_error(
    status: u16,
    headers: &HeaderMap,
    body: &[u8],
    kind: CallKind,
    now: Instant,
) -> ProviderError {
    let code = graph_code(body);
    let diag = match &code {
        Some(c) => format!("http:{status}:{c}"),
        None => format!("http:{status}"),
    };
    let is = |set: &[&str]| {
        code.as_deref()
            .is_some_and(|c| set.iter().any(|s| s.eq_ignore_ascii_case(c)))
    };
    let e = match status {
        300..=399 => {
            ProviderError::permanent("Microsoft answered with a redirect, which is never followed.")
        }
        _ if is(&NO_REST_CODES) => ProviderError::permanent(
            "This mailbox cannot be reached through Microsoft Graph (for example an on-premises Exchange mailbox).",
        ),
        400 | 410 if kind == CallKind::Delta && (status == 410 || is(&SYNC_STATE_CODES)) => {
            ProviderError::invalid_cursor(
                "Microsoft no longer has the sync state; a full sync is needed.",
            )
        }
        400 if is(&["ErrorInvalidIdMalformed"]) => {
            ProviderError::not_found("The item no longer exists in the mailbox.")
        }
        401 => ProviderError::auth(
            "Microsoft no longer accepts this account's authorization. Sign in to Microsoft again.",
        ),
        403 if is(&ACCESS_CODES) => ProviderError::auth(
            "The authorization does not allow mail access. Sign in to Microsoft again and approve the requested permissions.",
        ),
        403 if is(&["ErrorSendAsDenied"]) => ProviderError::permanent(
            "Microsoft does not allow sending from this address with this account.",
        ),
        404 | 410 => ProviderError::not_found("The item no longer exists in the mailbox."),
        409 | 412 => ProviderError::conflict("The mailbox changed."),
        413 => ProviderError::permanent("The message is too large for Microsoft Graph."),
        429 => throttled(headers, now),
        503 if retry_after(headers, now).is_some() => throttled(headers, now),
        507 => ProviderError::permanent("The mailbox is full."),
        500..=599 => ProviderError::transient("Microsoft Graph is temporarily unavailable."),
        _ => ProviderError::permanent("Microsoft Graph refused the request."),
    };
    e.with_diagnostic(diag)
}

/// The first `AADSTS` code of an identity-platform error body.
fn aadsts(v: &Value) -> Option<u64> {
    if let Some(n) = v
        .get("error_codes")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_u64)
    {
        return Some(n);
    }
    let d = v.get("error_description")?.as_str()?;
    let rest = d.strip_prefix("AADSTS")?;
    let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

/// Maps an error of the token endpoint
/// (`{"error", "error_description", "error_codes": [...]}`).
#[allow(clippy::too_many_lines)] // one arm per documented AADSTS code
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
    let number = parsed.as_ref().and_then(aadsts);
    let diag = match (code.is_empty(), number) {
        (false, Some(n)) => format!("oauth:{status}:{code}:AADSTS{n}"),
        (false, None) => format!("oauth:{status}:{code}"),
        _ => format!("oauth:{status}"),
    };
    let e = match (code.as_str(), number) {
        (_, Some(65_001 | 65_004)) => ProviderError::auth(
            "The app does not have consent to access this mailbox. Sign in again and accept; in a work or school organization an administrator may need to grant consent first.",
        ),
        (_, Some(90_094 | 90_095)) => ProviderError::auth(
            "An administrator must approve this app for your organization before you can sign in.",
        ),
        (_, Some(700_016)) => ProviderError::auth(
            "Microsoft did not find this app in the directory. Check the Application (client) ID, and that the tenant matches the account types the app supports.",
        ),
        (_, Some(7_000_218 | 700_025)) => ProviderError::auth(
            "The app registration is not a public client. Add the redirect URI under \"Mobile and desktop applications\", not \"Web\", and do not use a client secret.",
        ),
        (_, Some(9_002_327)) => ProviderError::auth(
            "The redirect URI is registered as a single-page application. Register it under \"Mobile and desktop applications\" instead.",
        ),
        (_, Some(9_002_331)) => ProviderError::auth(
            "The app is set up for personal Microsoft accounts only. Choose the \"Personal Microsoft accounts\" (consumers) tenant and sign in again.",
        ),
        (_, Some(50_020)) => ProviderError::auth(
            "This account is not in the selected tenant. Choose another tenant, or \"Work, school or personal\", and sign in again.",
        ),
        (_, Some(50_011)) => ProviderError::auth(
            "The redirect URI is not registered for this app. Register the URI Offtray shows, then sign in again.",
        ),
        (_, Some(53_003)) => ProviderError::permanent(
            "Your organization's Conditional Access policy blocks this sign-in.",
        ),
        (_, Some(50_076 | 50_079 | 50_078)) => ProviderError::auth(
            "Microsoft requires you to sign in again (for example for multi-factor authentication).",
        ),
        ("invalid_grant" | "interaction_required" | "consent_required", _) => ProviderError::auth(
            "Microsoft rejected the stored authorization (revoked, expired or replaced). Sign in to Microsoft again.",
        ),
        ("invalid_client" | "unauthorized_client", _) => ProviderError::auth(
            "Microsoft rejected the app registration. Check the Application (client) ID and the redirect URI, and sign in again.",
        ),
        ("invalid_scope", _) => {
            ProviderError::permanent("Microsoft refused the requested permissions for this app.")
        }
        ("access_denied", _) => {
            ProviderError::permanent("Microsoft refused the authorization for this account.")
        }
        ("temporarily_unavailable", _) => {
            ProviderError::transient("Microsoft sign-in is temporarily unavailable.")
        }
        _ => match status {
            429 => ProviderError::rate_limited(
                "Microsoft is limiting sign-in requests.",
                retry_after(headers, now),
            ),
            500..=599 => ProviderError::transient("Microsoft sign-in is temporarily unavailable."),
            300..=399 => ProviderError::permanent(
                "Microsoft answered with a redirect, which is never followed.",
            ),
            _ => ProviderError::permanent("Microsoft refused the sign-in request."),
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

    fn body(code: &str) -> Vec<u8> {
        format!(r#"{{"error":{{"code":"{code}","message":"x <b>secret</b>"}}}}"#).into_bytes()
    }

    #[test]
    fn maps_graph_statuses_and_codes() {
        let mut h = HeaderMap::new();
        h.insert(RETRY_AFTER, hyper::header::HeaderValue::from_static("7"));
        let none = HeaderMap::new();
        let cases: [(u16, &str, CallKind, &HeaderMap, ErrorCategory); 13] = [
            (
                401,
                "InvalidAuthenticationToken",
                CallKind::Normal,
                &none,
                ErrorCategory::Auth,
            ),
            (
                403,
                "ErrorAccessDenied",
                CallKind::Normal,
                &none,
                ErrorCategory::Auth,
            ),
            (
                404,
                "MailboxNotEnabledForRESTAPI",
                CallKind::Normal,
                &none,
                ErrorCategory::Permanent,
            ),
            (
                404,
                "ErrorItemNotFound",
                CallKind::Normal,
                &none,
                ErrorCategory::NotFound,
            ),
            (
                410,
                "SyncStateNotFound",
                CallKind::Delta,
                &none,
                ErrorCategory::InvalidCursor,
            ),
            (
                400,
                "resyncRequired",
                CallKind::Delta,
                &none,
                ErrorCategory::InvalidCursor,
            ),
            (
                400,
                "SyncStateNotFound",
                CallKind::Normal,
                &none,
                ErrorCategory::Permanent,
            ),
            (
                409,
                "ErrorIrresolvableConflict",
                CallKind::Normal,
                &none,
                ErrorCategory::Conflict,
            ),
            (
                413,
                "ErrorRequestEntityTooLarge",
                CallKind::Normal,
                &none,
                ErrorCategory::Permanent,
            ),
            (
                429,
                "ApplicationThrottled",
                CallKind::Normal,
                &h,
                ErrorCategory::RateLimited,
            ),
            (
                503,
                "ServiceUnavailable",
                CallKind::Normal,
                &h,
                ErrorCategory::RateLimited,
            ),
            (
                503,
                "ServiceUnavailable",
                CallKind::Normal,
                &none,
                ErrorCategory::Transient,
            ),
            (302, "", CallKind::Normal, &none, ErrorCategory::Permanent),
        ];
        for (status, code, kind, headers, category) in cases {
            let e = api_error(status, headers, &body(code), kind, NOW);
            assert_eq!(e.category, category, "{status} {code}");
            assert!(!e.message.contains("secret"));
        }
        let e = api_error(429, &h, b"", CallKind::Normal, NOW);
        assert_eq!(e.retry_after, Some(Duration::from_secs(7)));
        assert_eq!(e.diagnostic.as_deref(), Some("http:429"));
    }

    #[test]
    fn maps_identity_platform_errors() {
        let e = oauth_error(
            400,
            &HeaderMap::new(),
            br#"{"error":"invalid_grant","error_description":"AADSTS70008: expired <x>","error_codes":[70008]}"#,
            NOW,
        );
        assert_eq!(e.category, ErrorCategory::Auth);
        assert_eq!(
            e.diagnostic.as_deref(),
            Some("oauth:400:invalid_grant:AADSTS70008")
        );
        let e = oauth_error(
            400,
            &HeaderMap::new(),
            br#"{"error":"invalid_request","error_description":"AADSTS9002331: x"}"#,
            NOW,
        );
        assert_eq!(e.category, ErrorCategory::Auth);
        assert!(e.message.contains("consumers"));
        let e = oauth_error(
            400,
            &HeaderMap::new(),
            br#"{"error":"invalid_grant","error_codes":[53003]}"#,
            NOW,
        );
        assert_eq!(e.category, ErrorCategory::Permanent);
        let e = oauth_error(503, &HeaderMap::new(), b"<html>", NOW);
        assert_eq!(e.category, ErrorCategory::Transient);
        assert_eq!(safe_code("bad code<script>"), "badcodescript");
    }
}
