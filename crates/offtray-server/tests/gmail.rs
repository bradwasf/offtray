//! Gmail through the server, end to end, against the in-process fake Gmail
//! API (`offtray-testkit-gmail`): the redirect URI, the bring-your-own-client
//! OAuth flow (start, consent, callback, authorization status), creating the
//! account with the real engine, and revoking at the provider on removal.
//! The provider's endpoint override (`test-endpoints`) exists only in this
//! crate's dev-dependencies; the last test proves a normal build always
//! talks to Google.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::{Options, TestServer};
use offtray_contracts::provider::ProviderFactory;
use offtray_provider_gmail::{GmailProviderFactory, GoogleEndpoints, RuntimeOptions};
use offtray_testkit_gmail::{FakeGmail, FakeOptions, Route};
use serde_json::json;

const CLIENT_ID: &str = "synthetic-client-0001.apps.example";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn gmail_oauth_account_creation_and_revocation_through_the_server() {
    let fake = FakeGmail::start(FakeOptions::plain("owner@mailbox.example"))
        .await
        .unwrap();
    fake.register_client(CLIENT_ID, None);
    let runtime = RuntimeOptions::default()
        .with_endpoints(GoogleEndpoints::plain_loopback(fake.addr()).unwrap());
    let gmail: Arc<dyn ProviderFactory> = Arc::new(GmailProviderFactory::with_runtime(runtime));
    let server = TestServer::with(Options {
        real_engine: Some(vec![gmail]),
        ..Options::default()
    })
    .await;
    let owner = server.signed_in().await;

    // The redirect URI to register: the server's own loopback callback.
    let r = owner.get("/api/v1/oauth/redirect-uri").await;
    assert_eq!(r.status, 200, "{}", r.text());
    let redirect = format!("http://127.0.0.1:{}/api/v1/oauth/callback", server.port);
    assert_eq!(r.json()["redirectUri"], redirect.as_str());

    // Start: a consent URL at the provider.
    let r = owner
        .post(
            "/api/v1/oauth/authorizations",
            &json!({ "provider": "gmail", "clientId": CLIENT_ID }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let auth = r.json();
    assert_eq!(auth["status"], "pending");
    assert_eq!(auth["redirectUri"], redirect.as_str());
    let id = auth["authorizationId"].as_str().unwrap().to_owned();
    let url = auth["authorizationUrl"].as_str().unwrap().to_owned();

    // The owner consents in the browser; the provider redirects back.
    let consent = fake.consent(&url).unwrap();
    assert_eq!(consent.redirect_uri, redirect);
    let callback = format!(
        "/api/v1/oauth/callback?code={}&state={}",
        consent.code, consent.state
    );
    let browser = server.client();
    let r = browser.send(&browser.req("GET", &callback)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!r.text().contains(&consent.code), "no reflected input");

    // The authorization completes (the token exchange runs in the background).
    let mut status = String::new();
    for _ in 0..100 {
        let r = owner
            .get(&format!("/api/v1/oauth/authorizations/{id}"))
            .await;
        status = r.json()["status"].as_str().unwrap_or("").to_owned();
        if status != "pending" {
            assert_eq!(r.json()["emailAddress"], "owner@mailbox.example");
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(status, "complete");

    // The account, created with the real engine.
    let r = owner
        .post(
            "/api/v1/accounts",
            &json!({ "provider": "gmail", "authorizationId": id, "displayName": "Mail" }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let account = r.json();
    assert_eq!(account["provider"], "gmail");
    assert_eq!(account["emailAddress"], "owner@mailbox.example");
    let account_id = account["id"].as_str().unwrap().to_owned();
    // The authorization is single use.
    let again = owner
        .post(
            "/api/v1/accounts",
            &json!({ "provider": "gmail", "authorizationId": id }),
        )
        .await;
    assert!(again.status >= 400);

    // Removing the account revokes the token at the provider.
    let r = owner
        .send(&owner.req("DELETE", &format!("/api/v1/accounts/{account_id}")))
        .await;
    assert_eq!(r.status, 204, "{}", r.text());
    assert!(
        fake.requests().iter().any(|q| q.route == Route::Revoke),
        "the refresh token was revoked at the provider"
    );
    server.stop().await;
}

/// A normal build always talks to Google: the server's Gmail factory uses
/// Google's endpoints, and the endpoint override is not enabled by the
/// server's own (non-dev) dependencies.
#[test]
fn a_build_of_the_server_cannot_point_gmail_elsewhere() {
    let factories = offtray_server::engine::provider_factories();
    assert!(
        factories
            .iter()
            .any(|f| f.kind() == offtray_contracts::capabilities::ProviderKind::Gmail),
        "Gmail is composed"
    );
    assert_eq!(
        GmailProviderFactory::new().runtime().endpoints(),
        &GoogleEndpoints::google()
    );
    let manifest =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).unwrap();
    let deps = manifest
        .split("[dependencies]")
        .nth(1)
        .unwrap()
        .split("\n[")
        .next()
        .unwrap();
    let gmail = deps
        .lines()
        .find(|l| l.starts_with("offtray-provider-gmail"))
        .unwrap();
    assert!(!gmail.contains("test-endpoints"), "{gmail}");
    // No code path of the server can replace the endpoints.
    for file in [
        "src/engine.rs",
        "src/commands/run.rs",
        "src/config.rs",
        "src/cli.rs",
    ] {
        let src =
            std::fs::read_to_string(format!("{}/{file}", env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(!src.contains("with_endpoints"), "{file}");
        assert!(!src.contains("GoogleEndpoints::"), "{file}");
    }
}
