//! Microsoft accounts through the server, end to end, against the in-process
//! fake of Microsoft Graph (`offtray-testkit-graph`): the redirect URI, the
//! bring-your-own public client OAuth flow with a tenant (start, consent,
//! callback, authorization status), creating the account with the real
//! engine, sync, opening a body, trash as a move to Deleted Items, sending,
//! and removal (no revocation request: Microsoft has none). Consent denied
//! at Microsoft ends the authorization as `denied`. The provider's endpoint
//! override (`test-endpoints`) exists only in this crate's dev-dependencies;
//! the last test proves a normal build always talks to Microsoft.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use common::{Client, Options, TestServer};
use offtray_contracts::provider::ProviderFactory;
use offtray_provider_graph::{GraphProviderFactory, MicrosoftEndpoints, RuntimeOptions};
use offtray_testkit_graph::{DeliverOptions, FakeGraph, FakeOptions, Route};
use serde_json::{Value, json};

const CLIENT_ID: &str = "00000000-0000-4000-8000-00000000c1d0";
const OWNER: &str = "owner@mailbox.example";
const SUBJECT: &str = "Synthetic Graph hello";

async fn start() -> (FakeGraph, TestServer, Client) {
    let fake = FakeGraph::start(FakeOptions::plain(OWNER)).await.unwrap();
    // As the owner registers it: the loopback callback without a port.
    fake.register_redirect(CLIENT_ID, "http://127.0.0.1/api/v1/oauth/callback");
    let runtime = RuntimeOptions::default()
        .with_endpoints(MicrosoftEndpoints::plain_loopback(fake.addr()).unwrap());
    let graph: Arc<dyn ProviderFactory> = Arc::new(GraphProviderFactory::with_runtime(runtime));
    let server = TestServer::with(Options {
        real_engine: Some(vec![graph]),
        ..Options::default()
    })
    .await;
    let owner = server.signed_in().await;
    (fake, server, owner)
}

/// Starts an authorization for the `consumers` tenant; returns its id and
/// the consent URL.
async fn begin(server: &TestServer, owner: &Client) -> (String, String) {
    let r = owner
        .post(
            "/api/v1/oauth/authorizations",
            &json!({ "provider": "microsoft-graph", "clientId": CLIENT_ID, "tenant": "consumers" }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let auth = r.json();
    assert_eq!(auth["status"], "pending");
    let redirect = format!("http://127.0.0.1:{}/api/v1/oauth/callback", server.port);
    assert_eq!(auth["redirectUri"], redirect.as_str());
    let url = auth["authorizationUrl"].as_str().unwrap().to_owned();
    assert!(
        url.contains("/consumers/oauth2/v2.0/authorize?"),
        "the tenant is in the URL"
    );
    (auth["authorizationId"].as_str().unwrap().to_owned(), url)
}

async fn status(owner: &Client, id: &str) -> Value {
    for _ in 0..100 {
        let r = owner
            .get(&format!("/api/v1/oauth/authorizations/{id}"))
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        if r.json()["status"] != "pending" {
            return r.json();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("the authorization stayed pending");
}

fn raw(id: &str) -> Bytes {
    Bytes::from(format!(
        "Message-ID: <{id}@mailbox.example>\r\nDate: Thu, 15 Jan 2026 12:00:00 +0000\r\nFrom: Rowan <rowan@mailbox.example>\r\nTo: {OWNER}\r\nSubject: {SUBJECT}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSynthetic body text.\r\n"
    ))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn microsoft_oauth_sync_actions_send_and_removal_through_the_server() {
    let (fake, server, owner) = start().await;
    let delivered = fake.deliver(raw("g1"), &DeliverOptions::default());

    // The redirect URI to register: the server's own loopback callback.
    let r = owner.get("/api/v1/oauth/redirect-uri").await;
    assert_eq!(r.status, 200, "{}", r.text());
    let redirect = format!("http://127.0.0.1:{}/api/v1/oauth/callback", server.port);
    assert_eq!(r.json()["redirectUri"], redirect.as_str());

    // Start, consent at "Microsoft", callback.
    let (id, url) = begin(&server, &owner).await;
    let consent = fake.consent(&url).unwrap();
    assert_eq!(consent.redirect_uri, redirect);
    // Microsoft adds parameters of its own; they are ignored.
    let callback = format!(
        "/api/v1/oauth/callback?code={}&state={}&session_state=synthetic",
        consent.code, consent.state
    );
    let browser = server.client();
    let r = browser.send(&browser.req("GET", &callback)).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!r.text().contains(&consent.code), "no reflected input");
    let done = status(&owner, &id).await;
    assert_eq!(done["status"], "complete", "{done}");
    assert_eq!(done["emailAddress"], OWNER);
    assert_eq!(fake.token_tenants(), vec!["consumers".to_owned()]);

    // The account, created with the real engine.
    let r = owner
        .post(
            "/api/v1/accounts",
            &json!({ "provider": "microsoft-graph", "authorizationId": id, "displayName": "Outlook" }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let account = r.json();
    assert_eq!(account["provider"], "microsoft-graph");
    assert_eq!(account["emailAddress"], OWNER);
    let account_id = account["id"].as_str().unwrap().to_owned();
    // The authorization is single use.
    let again = owner
        .post(
            "/api/v1/accounts",
            &json!({ "provider": "microsoft-graph", "authorizationId": id }),
        )
        .await;
    assert!(again.status >= 400);

    // Sync brings the message into the inbox.
    let mut conv = Value::Null;
    for _ in 0..200 {
        let page = owner
            .get(&format!(
                "/api/v1/conversations?view=inbox&accountId={account_id}&limit=10"
            ))
            .await
            .json();
        if let Some(c) = page["items"]
            .as_array()
            .and_then(|i| i.iter().find(|c| c["subject"] == SUBJECT))
        {
            conv = c.clone();
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(conv["id"].is_string(), "the message was synced");
    let conv_id = conv["id"].as_str().unwrap().to_owned();
    let detail = owner.get(&format!("/api/v1/conversations/{conv_id}")).await;
    assert_eq!(detail.status, 200, "{}", detail.text());
    let message_id = detail.json()["messages"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = owner
        .get(&format!("/api/v1/messages/{message_id}/body"))
        .await;
    assert_eq!(body.status, 200, "{}", body.text());
    assert!(
        body.text().contains("Synthetic body text."),
        "{}",
        body.text()
    );

    // Trash: a move to Deleted Items at Microsoft, never a delete.
    let r = owner
        .post(
            "/api/v1/actions",
            &json!({ "operationId": "op_graph-trash-0001", "type": "trash", "conversationIds": [conv_id] }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let trash = fake.well_known_id("deleteditems").unwrap();
    let mut moved = false;
    for _ in 0..200 {
        if fake.message(&delivered).is_some_and(|m| m.folder == trash) {
            moved = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(moved, "the message moved to Deleted Items");

    // Send (no Undo Send wait): Microsoft sends and keeps the Sent copy.
    let r = owner
        .send(
            &owner
                .req("PATCH", "/api/v1/preferences")
                .json(&json!({ "undoSendSeconds": 0 })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let draft = owner
        .post(
            "/api/v1/drafts",
            &json!({ "accountId": account_id, "kind": "new" }),
        )
        .await;
    assert_eq!(draft.status, 200, "{}", draft.text());
    let draft = draft.json();
    let draft_id = draft["id"].as_str().unwrap().to_owned();
    let r = owner
        .send(
            &owner
                .req("PUT", &format!("/api/v1/drafts/{draft_id}"))
                .json(&json!({
                    "expectedRevision": draft["revision"],
                    "content": {
                        "identityId": draft["identityId"],
                        "to": [{ "name": null, "address": "recipient@example.org" }],
                        "cc": [], "bcc": [],
                        "subject": "Synthetic reply through Graph",
                        "bodyText": "Hello from the Graph test.",
                        "bodyHtml": null,
                    },
                })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let revision = r.json()["revision"].clone();
    let r = owner
        .post(
            &format!("/api/v1/drafts/{draft_id}/send"),
            &json!({ "idempotencyKey": "op_graph-send-0001", "expectedRevision": revision }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let mut sent = Vec::new();
    for _ in 0..200 {
        sent = fake.sent();
        if !sent.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(sent.len(), 1, "sent once");
    assert_eq!(sent[0].to, vec!["recipient@example.org".to_owned()]);

    // Removing the account sends nothing to Microsoft (there is no
    // revocation endpoint for a public client); the tokens are deleted.
    let before = fake.requests().len();
    let r = owner
        .send(&owner.req("DELETE", &format!("/api/v1/accounts/{account_id}")))
        .await;
    assert_eq!(r.status, 204, "{}", r.text());
    assert!(
        fake.requests()[before..]
            .iter()
            .all(|q| q.route != Route::Token),
        "no token request on removal"
    );

    // Nothing was ever deleted permanently; any DELETE removed a draft.
    assert_eq!(fake.permanent_delete_attempts(), 0);
    assert!(fake.deletes().iter().all(|d| d.was_draft));
    assert!(fake.message(&delivered).is_some());
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consent_denied_at_microsoft_ends_the_authorization() {
    let (_fake, server, owner) = start().await;
    let (id, url) = begin(&server, &owner).await;
    let state = url
        .split(['?', '&'])
        .find_map(|p| p.strip_prefix("state="))
        .unwrap()
        .to_owned();
    // What Microsoft sends back when the owner cancels the consent page.
    let callback = format!(
        "/api/v1/oauth/callback?error=access_denied&error_description=AADSTS65004%3A+synthetic&state={state}"
    );
    let browser = server.client();
    let r = browser.send(&browser.req("GET", &callback)).await;
    assert!(!r.text().contains("AADSTS"), "no reflected input");
    let done = status(&owner, &id).await;
    assert_eq!(done["status"], "denied", "{done}");
    // Nothing to create an account from.
    let r = owner
        .post(
            "/api/v1/accounts",
            &json!({ "provider": "microsoft-graph", "authorizationId": id }),
        )
        .await;
    assert!(r.status >= 400);
    server.stop().await;
}

/// A normal build always talks to Microsoft: the server's Graph factory
/// uses Microsoft's endpoints, and the endpoint override is not enabled by
/// the server's own (non-dev) dependencies.
#[test]
fn a_build_of_the_server_cannot_point_graph_elsewhere() {
    let factories = offtray_server::engine::provider_factories();
    assert!(
        factories
            .iter()
            .any(|f| f.kind() == offtray_contracts::capabilities::ProviderKind::MicrosoftGraph),
        "Microsoft Graph is composed"
    );
    assert!(
        GraphProviderFactory::new()
            .runtime()
            .endpoints()
            .is_microsoft()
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
    let graph = deps
        .lines()
        .find(|l| l.starts_with("offtray-provider-graph"))
        .unwrap();
    assert!(!graph.contains("test-endpoints"), "{graph}");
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
        assert!(!src.contains("MicrosoftEndpoints::"), "{file}");
    }
}
