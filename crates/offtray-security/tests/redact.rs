//! Redaction and the security event vocabulary (port of the legacy redact tests).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use offtray_contracts::SessionId;
use offtray_security::redact::{
    REDACTED, SENSITIVE_HEADERS, SecurityEvent, SignInMethod, is_sensitive_header,
    is_sensitive_key, redact_header_value, redact_json, scrub_credentials,
};
use serde_json::json;

#[test]
fn removes_secrets_from_nested_objects_and_strings() {
    let input = json!({
        "req": { "headers": {
            "Cookie": "offtray_session=abc",
            "authorization": "Bearer abc.def",
            "X-CSRF-Token": "csrf",
            "accept": "text/html",
        }},
        "account": { "password": "pw", "refresh_token": "rt", "alias": "acct-1" },
        "note": "failed with Bearer abcdef123 and basic dXNlcjpwYXNz",
        "list": [{ "accessToken": "x" }, { "bootstrapSecret": "y" }, { "recoveryCodes": ["z"] }],
    });
    let out = redact_json(&input, 8);
    let text = out.to_string();
    for secret in [
        "offtray_session=abc",
        "abc.def",
        "\"csrf\"",
        "\"pw\"",
        "\"rt\"",
        "abcdef123",
        "dXNlcjpwYXNz",
        "\"x\"",
        "\"y\"",
        "\"z\"",
    ] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    assert_eq!(out["req"]["headers"]["accept"], "text/html");
    assert_eq!(out["account"]["alias"], "acct-1");
    assert_eq!(out["account"]["password"], REDACTED);
    assert_eq!(input["account"]["password"], "pw", "input untouched");
    assert!(text.contains("Bearer [REDACTED]"));
}

#[test]
fn depth_is_capped() {
    let mut v = json!("leaf");
    for _ in 0..50 {
        v = json!({ "next": v });
    }
    let out = redact_json(&v, 8);
    assert!(out.to_string().contains("[Truncated]"));
}

#[test]
fn key_and_header_matching_is_case_and_separator_insensitive() {
    for k in [
        "Password",
        "refresh-token",
        "REFRESH_TOKEN",
        "x_csrf_token",
        "Set-Cookie",
        "client_secret",
        "databaseKey",
    ] {
        assert!(is_sensitive_key(k), "{k}");
    }
    for k in ["alias", "subjectLength", "accountId", "status"] {
        assert!(!is_sensitive_key(k), "{k}");
    }
    for h in SENSITIVE_HEADERS {
        assert!(is_sensitive_header(&h.to_ascii_uppercase()));
    }
    assert_eq!(
        redact_header_value("Cookie", "offtray_session=abc"),
        REDACTED
    );
    assert_eq!(redact_header_value("Accept", "text/html"), "text/html");
}

#[test]
fn credential_scrubbing_keeps_ordinary_text() {
    assert_eq!(
        scrub_credentials("no secrets here, basically"),
        "no secrets here, basically"
    );
    assert_eq!(
        scrub_credentials("Authorization: Bearer   a.b-c_d~e+f/g="),
        "Authorization: Bearer [REDACTED]"
    );
    assert_eq!(
        scrub_credentials("ünïcödé Bearer tok ✓"),
        "ünïcödé Bearer [REDACTED] ✓"
    );
    assert_eq!(scrub_credentials("rebearer x"), "rebearer x");
}

#[test]
fn security_events_carry_no_secrets() {
    let sid = SessionId::new("session-1").unwrap();
    let e = SecurityEvent::SessionCreated {
        session_id: sid.clone(),
        method: SignInMethod::Passkey,
    };
    assert_eq!(e.kind(), "session_created");
    assert_eq!(e.session_id(), Some(&sid));
    assert_eq!(e.detail(), json!({ "method": "passkey" }));
    let e = SecurityEvent::RateLimited { route: "enroll" };
    assert_eq!(e.kind(), "rate_limited");
    assert_eq!(e.detail(), json!({ "route": "enroll" }));
    assert_eq!(SecurityEvent::CsrfFailed.detail(), json!({}));
    assert_eq!(SecurityEvent::BootstrapLocked.kind(), "bootstrap_locked");
}
