//! The Rust route table equals the operations of `openapi.json` exactly.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::similar_names
)]

mod common;

use std::collections::BTreeMap;

use offtray_contracts::errors::ApiErrorCode;
use offtray_contracts::routes::{
    API_PREFIX, CSRF_HEADER, Method, ROUTES, RouteAuth, SESSION_COOKIE, SESSION_COOKIE_SECURE,
};

type Op = (String, String, String);

fn openapi_operations() -> BTreeMap<String, Op> {
    let doc = common::openapi();
    let mut ops = BTreeMap::new();
    for (path, item) in doc["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            let name = op["operationId"].as_str().unwrap().to_owned();
            let auth = op["x-auth"].as_str().unwrap().to_owned();
            let previous = ops.insert(name.clone(), (method.to_uppercase(), path.clone(), auth));
            assert!(previous.is_none(), "duplicate operationId {name}");
        }
    }
    ops
}

#[test]
fn route_table_equals_openapi_operations() {
    let rust: BTreeMap<String, Op> = ROUTES
        .iter()
        .map(|r| {
            let op = (
                r.method.as_str().to_owned(),
                r.path.to_owned(),
                r.auth.as_str().to_owned(),
            );
            (r.name.as_str().to_owned(), op)
        })
        .collect();
    assert_eq!(rust.len(), ROUTES.len(), "duplicate route names");
    assert_eq!(rust, openapi_operations());
}

#[test]
fn constants_and_prefix() {
    assert_eq!(common::openapi()["servers"][0]["url"], API_PREFIX);
    assert_eq!(API_PREFIX, "/api/v1");
    assert_eq!(CSRF_HEADER, "x-csrf-token");
    let schemes = &common::openapi()["components"]["securitySchemes"];
    assert_eq!(schemes["session"]["name"], SESSION_COOKIE);
    assert_eq!(schemes["csrf"]["name"], CSRF_HEADER);
    assert_eq!(SESSION_COOKIE_SECURE, format!("__Host-{SESSION_COOKIE}"));
}

#[test]
fn path_parameters_match_openapi() {
    let doc = common::openapi();
    for route in ROUTES {
        let op = &doc["paths"][route.path][route.method.as_str().to_lowercase()];
        let mut documented: Vec<String> = op["parameters"].as_array().map_or_else(Vec::new, |ps| {
            ps.iter()
                .filter(|p| p["in"] == "path")
                .map(|p| p["name"].as_str().unwrap().to_owned())
                .collect()
        });
        let mut ours: Vec<String> = route.path_params().map(str::to_owned).collect();
        documented.sort();
        ours.sort();
        assert_eq!(ours, documented, "{}", route.name);
    }
}

#[test]
fn only_the_documented_routes_skip_the_session() {
    let mut open: Vec<&str> = ROUTES
        .iter()
        .filter(|r| r.auth != RouteAuth::Session)
        .map(|r| r.name.as_str())
        .collect();
    open.sort_unstable();
    assert_eq!(
        open,
        [
            "desktopExchange",
            "enroll",
            "getMeta",
            "oauthCallback",
            "passkeyLoginOptions",
            "passkeyLoginVerify",
            "recoverySignIn",
        ]
    );
    // The session token header is required on EVERY session route (GET and
    // the event stream included): the cookie alone never authenticates.
    let csrf = ROUTES.iter().filter(|r| r.requires_csrf()).count();
    let session = ROUTES
        .iter()
        .filter(|r| r.auth == RouteAuth::Session)
        .count();
    assert_eq!(csrf, session);
    assert!(
        ROUTES
            .iter()
            .any(|r| r.requires_csrf() && r.method == Method::Get)
    );
}

#[test]
fn error_status_mapping() {
    let expected = [
        (ApiErrorCode::Unauthenticated, 401),
        (ApiErrorCode::Forbidden, 403),
        (ApiErrorCode::NotFound, 404),
        (ApiErrorCode::ValidationFailed, 400),
        (ApiErrorCode::Conflict, 409),
        (ApiErrorCode::PreconditionFailed, 412),
        (ApiErrorCode::RateLimited, 429),
        (ApiErrorCode::OriginRejected, 403),
        (ApiErrorCode::CsrfFailed, 403),
        (ApiErrorCode::PayloadTooLarge, 413),
        (ApiErrorCode::Unsupported, 422),
        (ApiErrorCode::ProviderError, 502),
        (ApiErrorCode::Unavailable, 503),
        (ApiErrorCode::Internal, 500),
    ];
    assert_eq!(expected.len(), ApiErrorCode::ALL.len());
    for (code, status) in expected {
        assert_eq!(code.http_status(), status, "{code}");
        assert_eq!(serde_json::to_value(code).unwrap(), code.as_str());
    }
}
