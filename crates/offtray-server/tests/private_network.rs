//! Security review I-4: asking for the private-network exception (which lets
//! the server connect to loopback, private and link-local addresses on any
//! port but 25) in `POST /accounts/test` or `POST /accounts` needs a recent
//! sign-in, so a session that did not just sign in cannot probe the owner's
//! network. Without the exception nothing changes.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::time::Duration;

use common::TestServer;
use serde_json::{Value, json};

fn settings(allow_private_network: bool) -> Value {
    json!({
        "imap": { "host": "127.0.0.1", "port": 1143, "security": "starttls" },
        "smtp": { "host": "127.0.0.1", "port": 1587, "security": "starttls" },
        "auth": { "type": "password", "username": "owner@example.test", "password": "synthetic" },
        "allowPrivateNetwork": allow_private_network,
    })
}

fn account(allow_private_network: bool) -> Value {
    json!({
        "provider": "imap-smtp",
        "presetId": null,
        "displayName": "Home server",
        "emailAddress": "owner@example.test",
        "settings": settings(allow_private_network),
    })
}

#[tokio::test]
async fn the_private_network_exception_needs_a_recent_sign_in() {
    let server = TestServer::start().await;
    let owner = server.signed_in().await;

    // Just signed in: allowed.
    let r = owner.post("/api/v1/accounts/test", &settings(true)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(server.engine.was_called("test_imap_smtp"));
    server.engine.calls.lock().unwrap().clear();

    // Not signed in recently: refused before the engine is reached.
    server.advance(offtray_server::auth::SENSITIVE_WINDOW + Duration::from_secs(1));
    let r = owner.post("/api/v1/accounts/test", &settings(true)).await;
    assert_eq!(r.status, 403, "{}", r.text());
    assert_eq!(r.code(), "forbidden");
    assert!(r.text().contains("recent sign-in"), "{}", r.text());
    let r = owner.post("/api/v1/accounts", &account(true)).await;
    assert_eq!(r.status, 403, "{}", r.text());
    assert_eq!(r.code(), "forbidden");
    assert!(!server.engine.was_called("test_imap_smtp"));
    assert!(!server.engine.was_called("create_account"));

    // Without the exception the same session goes on as before.
    let r = owner.post("/api/v1/accounts/test", &settings(false)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let r = owner.post("/api/v1/accounts", &account(false)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(server.engine.was_called("test_imap_smtp"));
    assert!(server.engine.was_called("create_account"));
    server.engine.calls.lock().unwrap().clear();

    // Signing in again on the device is enough.
    let fresh = server.signed_in().await;
    let r = fresh.post("/api/v1/accounts/test", &settings(true)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let r = fresh.post("/api/v1/accounts", &account(true)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(server.engine.was_called("create_account"));
    server.stop().await;
}
