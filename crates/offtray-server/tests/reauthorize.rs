//! `POST /accounts/{accountId}/reauthorize` through the server: the session,
//! CSRF and recent-sign-in rules (a sensitive change, like removing an
//! account), validation before the engine is reached, the security log, and
//! the real engine against the in-process Gmail and Microsoft Graph fakes:
//! a grant for another mailbox is refused and changes nothing, the
//! account's own mailbox renews its credentials in place, keeps its local
//! data and resumes syncing.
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
use serde_json::{Value, json};

const PASSWORD_CANARY: &str = "CANARY-reauth-pass-5d1f";

fn path(account: &str) -> String {
    format!("/api/v1/accounts/{account}/reauthorize")
}

fn imap_body() -> Value {
    json!({ "provider": "imap-smtp", "password": PASSWORD_CANARY })
}

#[tokio::test]
async fn reauthorizing_needs_a_session_csrf_and_a_recent_sign_in() {
    let server = TestServer::start().await;
    let account = server.seed.account_a.to_string();

    // No session.
    let anon = server.client();
    let r = anon.post(&path(&account), &imap_body()).await;
    assert_eq!(r.status, 401, "{}", r.text());
    assert_eq!(r.code(), "unauthenticated");

    // A session without its CSRF token, or from another origin.
    let owner = server.signed_in().await;
    let r = owner
        .send(
            &owner
                .req("POST", &path(&account))
                .json(&imap_body())
                .without("X-CSRF-Token"),
        )
        .await;
    assert_eq!(r.status, 401, "{}", r.text());
    let r = owner
        .send(
            &owner
                .req("POST", &path(&account))
                .json(&imap_body())
                .set("Origin", "http://evil.example"),
        )
        .await;
    assert_eq!(r.status, 403, "{}", r.text());
    assert!(!server.engine.was_called("reauthorize_account"));

    // A session that did not sign in recently: refused, engine untouched.
    server.advance(offtray_server::auth::SENSITIVE_WINDOW + Duration::from_secs(1));
    let r = owner.post(&path(&account), &imap_body()).await;
    assert_eq!(r.status, 403, "{}", r.text());
    assert_eq!(r.code(), "forbidden");
    assert!(r.text().contains("recent sign-in"), "{}", r.text());
    assert!(!server.engine.was_called("reauthorize_account"));

    // Signing in again on the device is enough.
    let fresh = server.signed_in().await;
    // Malformed bodies never reach the engine.
    for body in [
        json!({ "provider": "imap-smtp" }),
        json!({ "provider": "imap-smtp", "password": "" }),
        json!({ "provider": "mock" }),
        json!({ "provider": "gmail", "authorizationId": "a", "emailAddress": "x@example.org" }),
        json!({ "provider": "imap-smtp", "password": "p", "username": "other@example.org" }),
    ] {
        let r = fresh.post(&path(&account), &body).await;
        assert_eq!(r.status, 400, "{body}: {}", r.text());
        assert_eq!(r.code(), "validation_failed");
    }
    assert!(!server.engine.was_called("reauthorize_account"));
    // An unknown account.
    let r = fresh
        .post(&path("01JK3V7Q9ZACCT000000000099"), &imap_body())
        .await;
    assert_eq!(r.status, 404, "{}", r.text());

    // Allowed: the account comes back, never the credentials.
    let r = fresh.post(&path(&account), &imap_body()).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(r.json()["id"].is_string());
    assert!(!r.text().contains(PASSWORD_CANARY));
    assert!(server.engine.was_called("reauthorize_account"));

    // Recorded in the security log, with the account and nothing else.
    let events = server
        .store
        .read(|rx| rx.security_events().list(100, None))
        .await
        .unwrap();
    let event = events
        .iter()
        .find(|e| e.kind == "account_reauthorized")
        .expect("a security event");
    assert!(event.account_id.is_some());
    assert!(!format!("{events:?}").contains(PASSWORD_CANARY));
    server.stop().await;
}

/* ------------------------------------------------------------ real engine */

/// Polls the account list until `account`'s sync phase is `phase`.
async fn wait_phase(owner: &Client, account: &str, phase: &str) -> Value {
    let mut seen = Value::Null;
    for _ in 0..200 {
        let accounts = owner.get("/api/v1/accounts").await.json();
        if let Some(a) = accounts["items"]
            .as_array()
            .and_then(|i| i.iter().find(|a| a["id"] == account))
        {
            if a["sync"]["phase"] == phase {
                return a.clone();
            }
            seen = a.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{account} never reached {phase}: {seen}");
}

/// Polls an inbox until a conversation with `subject` is listed.
async fn wait_subject(owner: &Client, account: &str, subject: &str) -> Value {
    for _ in 0..200 {
        let page = owner
            .get(&format!(
                "/api/v1/conversations?view=inbox&accountId={account}&limit=50"
            ))
            .await
            .json();
        if let Some(c) = page["items"]
            .as_array()
            .and_then(|i| i.iter().find(|c| c["subject"] == subject))
        {
            return c.clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("{subject} was never synced");
}

/// Polls an authorization until it is no longer pending.
async fn wait_authorization(owner: &Client, id: &str) -> Value {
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

fn raw(id: &str, to: &str, subject: &str) -> Bytes {
    Bytes::from(format!(
        "Message-ID: <{id}@mailbox.example>\r\nDate: Thu, 15 Jan 2026 12:00:00 +0000\r\nFrom: Rowan <rowan@mailbox.example>\r\nTo: {to}\r\nSubject: {subject}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nSynthetic body text.\r\n"
    ))
}

mod gmail {
    use offtray_provider_gmail::{GmailProviderFactory, GoogleEndpoints, RuntimeOptions};
    use offtray_testkit_gmail::{DeliverOptions, FakeGmail, FakeOptions};

    use super::*;

    const CLIENT_ID: &str = "synthetic-client-0001.apps.example";
    const OWNER: &str = "owner@mailbox.example";
    const OTHER: &str = "someone.else@mailbox.example";

    /// Start, consent at the fake, callback; returns the completed id.
    async fn authorize(fake: &FakeGmail, server: &TestServer, owner: &Client) -> Value {
        let r = owner
            .post(
                "/api/v1/oauth/authorizations",
                &json!({ "provider": "gmail", "clientId": CLIENT_ID }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let id = r.json()["authorizationId"].as_str().unwrap().to_owned();
        let url = r.json()["authorizationUrl"].as_str().unwrap().to_owned();
        let consent = fake.consent(&url).unwrap();
        let browser = server.client();
        let r = browser
            .send(&browser.req(
                "GET",
                &format!(
                    "/api/v1/oauth/callback?code={}&state={}",
                    consent.code, consent.state
                ),
            ))
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let done = wait_authorization(owner, &id).await;
        assert_eq!(done["status"], "complete", "{done}");
        done
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn gmail_is_reauthorized_in_place_and_only_for_its_own_mailbox() {
        let fake = FakeGmail::start(FakeOptions::plain(OWNER)).await.unwrap();
        fake.register_client(CLIENT_ID, None);
        fake.deliver(raw("r1", OWNER, "Before"), &DeliverOptions::default());
        let runtime = RuntimeOptions::default()
            .with_endpoints(GoogleEndpoints::plain_loopback(fake.addr()).unwrap());
        let gmail: Arc<dyn ProviderFactory> = Arc::new(GmailProviderFactory::with_runtime(runtime));
        let server = TestServer::with(Options {
            real_engine: Some(vec![gmail]),
            ..Options::default()
        })
        .await;
        let owner = server.signed_in().await;

        let first = authorize(&fake, &server, &owner).await;
        let r = owner
            .post(
                "/api/v1/accounts",
                &json!({ "provider": "gmail", "authorizationId": first["authorizationId"] }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let account = r.json()["id"].as_str().unwrap().to_owned();
        let conv = wait_subject(&owner, &account, "Before").await;
        let conv_id = conv["id"].as_str().unwrap().to_owned();
        // Local data: a pin and a new name.
        let r = owner
            .post(
                "/api/v1/actions",
                &json!({ "operationId": "op_reauth-pin-00001", "type": "pin", "conversationIds": [conv_id] }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let r = owner
            .send(
                &owner
                    .req("PATCH", &format!("/api/v1/accounts/{account}"))
                    .json(&json!({ "displayName": "Kept name" })),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());

        // Google revokes the grant: sync stops and asks to sign in again.
        fake.revoke_all_tokens();
        fake.expire_access_tokens();
        let r = owner
            .send(&owner.req("POST", &format!("/api/v1/accounts/{account}/sync")))
            .await;
        assert_eq!(r.status, 204, "{}", r.text());
        let parked = wait_phase(&owner, &account, "auth_required").await;
        assert_eq!(parked["sync"]["errorCategory"], "auth");

        // A grant for another Google account: 409, nothing changes.
        fake.mailbox(|m| OTHER.clone_into(&mut m.email));
        let other = authorize(&fake, &server, &owner).await;
        assert_eq!(other["emailAddress"], OTHER);
        let r = owner
            .post(
                &path(&account),
                &json!({ "provider": "gmail", "authorizationId": other["authorizationId"] }),
            )
            .await;
        assert_eq!(r.status, 409, "{}", r.text());
        assert_eq!(r.code(), "conflict");
        assert!(!r.text().contains(OTHER), "{}", r.text());
        let still = wait_phase(&owner, &account, "auth_required").await;
        assert_eq!(still["emailAddress"], OWNER);
        // That grant is gone.
        let r = owner
            .get(&format!(
                "/api/v1/oauth/authorizations/{}",
                other["authorizationId"].as_str().unwrap()
            ))
            .await;
        assert_eq!(r.status, 404, "{}", r.text());

        // The account's own mailbox: renewed in place, sync resumes.
        fake.mailbox(|m| OWNER.clone_into(&mut m.email));
        let own = authorize(&fake, &server, &owner).await;
        let r = owner
            .post(
                &path(&account),
                &json!({ "provider": "gmail", "authorizationId": own["authorizationId"] }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let renewed = r.json();
        assert_eq!(renewed["id"], account.as_str());
        assert_eq!(renewed["displayName"], "Kept name");
        assert_ne!(renewed["sync"]["phase"], "auth_required");
        assert_eq!(renewed["sync"]["errorCategory"], Value::Null);
        assert!(!r.text().to_lowercase().contains("token"));

        fake.deliver(raw("r2", OWNER, "After"), &DeliverOptions::default());
        let r = owner
            .send(&owner.req("POST", &format!("/api/v1/accounts/{account}/sync")))
            .await;
        assert_eq!(r.status, 204, "{}", r.text());
        wait_subject(&owner, &account, "After").await;
        let pinned = owner
            .get(&format!(
                "/api/v1/conversations?view=pinned&accountId={account}&limit=50"
            ))
            .await
            .json();
        assert!(
            pinned["items"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c["id"] == conv["id"]),
            "the pin was kept: {pinned}"
        );
        let list = owner.get("/api/v1/accounts").await.json();
        let gmail_accounts = list["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["provider"] == "gmail")
            .count();
        assert_eq!(gmail_accounts, 1, "no second account: {list}");
        server.stop().await;
    }
}

mod graph {
    use offtray_provider_graph::{GraphProviderFactory, MicrosoftEndpoints, RuntimeOptions};
    use offtray_testkit_graph::{DeliverOptions, FakeGraph, FakeOptions};

    use super::*;

    const CLIENT_ID: &str = "00000000-0000-4000-8000-00000000c1d0";
    const OWNER: &str = "owner@mailbox.example";
    const OTHER: &str = "colleague@mailbox.example";

    async fn authorize(fake: &FakeGraph, server: &TestServer, owner: &Client) -> Value {
        let r = owner
            .post(
                "/api/v1/oauth/authorizations",
                &json!({ "provider": "microsoft-graph", "clientId": CLIENT_ID, "tenant": "consumers" }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let id = r.json()["authorizationId"].as_str().unwrap().to_owned();
        let url = r.json()["authorizationUrl"].as_str().unwrap().to_owned();
        let consent = fake.consent(&url).unwrap();
        let browser = server.client();
        let r = browser
            .send(&browser.req(
                "GET",
                &format!(
                    "/api/v1/oauth/callback?code={}&state={}",
                    consent.code, consent.state
                ),
            ))
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let done = wait_authorization(owner, &id).await;
        assert_eq!(done["status"], "complete", "{done}");
        done
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn microsoft_is_reauthorized_in_place_and_only_for_its_own_mailbox() {
        let fake = FakeGraph::start(FakeOptions::plain(OWNER)).await.unwrap();
        fake.register_redirect(CLIENT_ID, "http://127.0.0.1/api/v1/oauth/callback");
        fake.deliver(raw("m1", OWNER, "Before"), &DeliverOptions::default());
        let runtime = RuntimeOptions::default()
            .with_endpoints(MicrosoftEndpoints::plain_loopback(fake.addr()).unwrap());
        let graph: Arc<dyn ProviderFactory> = Arc::new(GraphProviderFactory::with_runtime(runtime));
        let server = TestServer::with(Options {
            real_engine: Some(vec![graph]),
            ..Options::default()
        })
        .await;
        let owner = server.signed_in().await;

        let first = authorize(&fake, &server, &owner).await;
        let r = owner
            .post(
                "/api/v1/accounts",
                &json!({ "provider": "microsoft-graph", "authorizationId": first["authorizationId"] }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        let account = r.json()["id"].as_str().unwrap().to_owned();
        wait_subject(&owner, &account, "Before").await;

        fake.revoke_all_tokens();
        fake.expire_access_tokens();
        let r = owner
            .send(&owner.req("POST", &format!("/api/v1/accounts/{account}/sync")))
            .await;
        assert_eq!(r.status, 204, "{}", r.text());
        wait_phase(&owner, &account, "auth_required").await;

        // Signed in as someone else: refused.
        fake.set_profile_mail(Some(OTHER));
        let other = authorize(&fake, &server, &owner).await;
        assert_eq!(other["emailAddress"], OTHER);
        let r = owner
            .post(
                &path(&account),
                &json!({ "provider": "microsoft-graph", "authorizationId": other["authorizationId"] }),
            )
            .await;
        assert_eq!(r.status, 409, "{}", r.text());
        wait_phase(&owner, &account, "auth_required").await;

        // A Gmail-shaped request for a Microsoft account: refused.
        fake.set_profile_mail(Some(OWNER));
        let own = authorize(&fake, &server, &owner).await;
        let r = owner
            .post(
                &path(&account),
                &json!({ "provider": "gmail", "authorizationId": own["authorizationId"] }),
            )
            .await;
        assert_eq!(r.status, 400, "{}", r.text());

        // The account's own mailbox.
        let r = owner
            .post(
                &path(&account),
                &json!({ "provider": "microsoft-graph", "authorizationId": own["authorizationId"] }),
            )
            .await;
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.json()["id"], account.as_str());
        assert_eq!(r.json()["emailAddress"], OWNER);
        fake.deliver(raw("m2", OWNER, "After"), &DeliverOptions::default());
        let r = owner
            .send(&owner.req("POST", &format!("/api/v1/accounts/{account}/sync")))
            .await;
        assert_eq!(r.status, 204, "{}", r.text());
        wait_subject(&owner, &account, "After").await;
        wait_subject(&owner, &account, "Before").await;
        server.stop().await;
    }
}
