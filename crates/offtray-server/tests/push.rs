//! Web Push end to end: the real routes, the real push service and HTTPS
//! transport, a local fake push service and a test subscriber that
//! decrypts what arrives. No network, no credentials.
//!
//! Covers authentication and the session token header, endpoint and key
//! validation (allowlist, SSRF shapes), the device limit, cleanup when a
//! session is revoked or signs out, rotation, delivery (exact payload,
//! headers, VAPID), coalescing, quiet hours, mute, the master switch,
//! 404/410 cleanup, retry and give-up, and the test push.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::time::Duration;

use common::push::{fast_config, install_fake, subscription};
use common::{Client, TestServer};
use offtray_contracts::events::ServerEvent;
use offtray_push::testing::{Answer, FakePushService, Received, Subscriber};
use offtray_server::push::{PushConfig, VAPID_SECRET};
use serde_json::{Value, json};

async fn wait_for(fake: &FakePushService, n: usize) -> Vec<Received> {
    for _ in 0..250 {
        let got = fake.received();
        if got.len() >= n {
            return got;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("expected {n} pushes, got {}", fake.received().len());
}

/// Nothing more arrives for `quiet` (a push arriving early is the bug this
/// catches, so load can only make the test slower, never wrong).
async fn settle(fake: &FakePushService, n: usize, quiet: Duration) {
    tokio::time::sleep(quiet).await;
    assert_eq!(fake.received().len(), n, "unexpected extra pushes");
}

fn new_mail(server: &TestServer, count: u64) {
    server
        .engine
        .events
        .send(ServerEvent::NewMail {
            account_id: server.seed.account_a.clone(),
            count,
        })
        .unwrap();
}

async fn enable(c: &Client) -> String {
    let r = c.send(&c.req("POST", "/api/v1/push/key")).await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()["vapidPublicKey"].as_str().unwrap().to_owned()
}

async fn subscribe(c: &Client, sub: &Subscriber, path: &str) -> Value {
    let r = c
        .post("/api/v1/push/subscriptions", &subscription(sub, path))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

async fn patch(c: &Client, body: &Value) -> Value {
    let r = c
        .send(&c.req("PATCH", "/api/v1/push/preferences").json(body))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

async fn state(c: &Client) -> Value {
    let r = c.get("/api/v1/push").await;
    assert_eq!(r.status, 200, "{}", r.text());
    r.json()
}

/// The push state once `done` holds (the fake logs a request before the
/// server has recorded its answer).
async fn state_when(c: &Client, done: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..250 {
        let s = state(c).await;
        if done(&s) {
            return s;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "the push state never reached the expected shape: {}",
        state(c).await
    );
}

/// The decrypted JSON of a push.
fn plaintext(sub: &Subscriber, r: &Received) -> String {
    assert_eq!(r.body.len(), 230, "every push body has the same size");
    String::from_utf8(sub.decrypt(&r.body).unwrap()).unwrap()
}

#[tokio::test]
async fn routes_need_a_session_and_its_token_header() {
    let server = TestServer::start().await;
    let _fake = install_fake(&server, fast_config()).await;
    let anon = server.client();
    let signed = server.signed_in().await;
    let mut no_token = signed.clone();
    no_token.csrf = None;
    let calls = [
        ("GET", "/api/v1/push", None),
        ("POST", "/api/v1/push/key", None),
        (
            "POST",
            "/api/v1/push/subscriptions",
            Some(subscription(&Subscriber::generate(), "a")),
        ),
        ("DELETE", "/api/v1/push/subscriptions/pushsub01", None),
        ("POST", "/api/v1/push/test", None),
        (
            "PATCH",
            "/api/v1/push/preferences",
            Some(json!({ "enabled": false })),
        ),
    ];
    for (method, path, body) in calls {
        for c in [&anon, &no_token] {
            let mut req = c.req(method, path);
            if let Some(b) = &body {
                req = req.json(b);
            }
            let r = c.send(&req).await;
            assert_eq!(r.status, 401, "{method} {path}");
        }
    }
    // A foreign origin is refused before anything else.
    let r = signed
        .send(
            &signed
                .req("POST", "/api/v1/push/key")
                .set("Origin", "https://evil.example"),
        )
        .await;
    assert_eq!(r.status, 403);
    assert_eq!(state(&signed).await["vapidPublicKey"], Value::Null);
    server.stop().await;
}

#[tokio::test]
async fn push_is_unavailable_until_installed() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let r = c.get("/api/v1/push").await;
    assert_eq!(r.status, 503);
    assert_eq!(r.code(), "unavailable");
    server.stop().await;
}

#[tokio::test]
async fn the_key_is_made_once_and_its_private_half_stays_in_the_secret_store() {
    let server = TestServer::start().await;
    let _fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    let before = state(&c).await;
    assert_eq!(before["vapidPublicKey"], Value::Null);
    assert_eq!(before["devices"], json!([]));
    assert_eq!(before["maxDevices"], 20);
    assert_eq!(
        before["preferences"],
        json!({ "enabled": true, "includeCount": false, "quietHours": null, "mutedAccountIds": [] })
    );
    // Subscribing before enabling is refused.
    let r = c
        .post(
            "/api/v1/push/subscriptions",
            &subscription(&Subscriber::generate(), "early"),
        )
        .await;
    assert_eq!(r.status, 409);
    let key = enable(&c).await;
    assert_eq!(key.len(), 87, "base64url of a 65-octet point");
    assert_eq!(enable(&c).await, key, "idempotent");
    assert_eq!(state(&c).await["vapidPublicKey"], key.as_str());
    let stored = server
        .store
        .read(|rx| rx.push_settings().vapid_public_key())
        .await
        .unwrap();
    assert_eq!(stored.as_deref(), Some(key.as_str()));
    assert!(VAPID_SECRET.starts_with("push/"));
    server.stop().await;
}

#[tokio::test]
async fn endpoints_and_keys_are_validated_before_anything_is_stored() {
    let server = TestServer::start().await;
    let _fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    enable(&c).await;
    let sub = Subscriber::generate();
    let good = subscription(&sub, "x");
    let bad_endpoints = [
        "http://fcm.googleapis.com/fcm/send/x",
        "https://push.example.com/x",
        "https://fcm.googleapis.com.evil.example/x",
        "https://evil.example/fcm.googleapis.com/x",
        "https://127.0.0.1/x",
        "https://[::1]/x",
        "https://2130706433/x",
        "https://user@fcm.googleapis.com/x",
        "https://fcm.googleapis.com:8443/x",
        "https://push.apple.com/x",
        "https://localhost/x",
        "https://169.254.169.254/latest/meta-data",
        "https://fcm.googleapis.com/x#frag",
        "file:///etc/passwd",
        "",
    ];
    for e in bad_endpoints {
        let mut body = good.clone();
        body["endpoint"] = json!(e);
        let r = c.post("/api/v1/push/subscriptions", &body).await;
        assert_eq!(r.status, 400, "{e}: {}", r.text());
        assert_eq!(r.code(), "validation_failed");
        assert!(!r.text().contains("evil"), "the endpoint is not echoed");
    }
    let long = format!("https://fcm.googleapis.com/{}", "a".repeat(2100));
    let mut body = good.clone();
    body["endpoint"] = json!(long);
    assert_eq!(
        c.post("/api/v1/push/subscriptions", &body).await.status,
        400
    );
    for (field, value) in [
        ("p256dh", json!("AAAA")),
        ("p256dh", json!("B".repeat(87))),
        ("p256dh", json!("A".repeat(200))),
        ("auth", json!("AAAA")),
        ("auth", json!("A".repeat(100))),
    ] {
        let mut body = good.clone();
        body["keys"][field] = value;
        let r = c.post("/api/v1/push/subscriptions", &body).await;
        assert_eq!(r.status, 400, "{field}: {}", r.text());
    }
    let mut body = good.clone();
    body["expirationTime"] = Value::Null;
    assert_eq!(
        c.post("/api/v1/push/subscriptions", &body).await.status,
        400,
        "unknown fields are refused"
    );
    assert_eq!(state(&c).await["devices"], json!([]));
    // The real thing, on each allowlisted service shape.
    for (endpoint, service) in [
        ("https://web.push.apple.com/QGF1aWQ", "apple"),
        ("https://fcm.googleapis.com/fcm/send/abc:def", "google"),
        (
            "https://updates.push.services.mozilla.com/wpush/v2/gAAA",
            "mozilla",
        ),
        (
            "https://db5p.notify.windows.com/w/?token=BQYAAAB",
            "microsoft",
        ),
    ] {
        let mut body = good.clone();
        body["endpoint"] = json!(endpoint);
        let r = c.post("/api/v1/push/subscriptions", &body).await;
        assert_eq!(r.status, 200, "{endpoint}: {}", r.text());
        assert_eq!(r.json()["service"], service);
        assert!(
            !r.text().contains("token="),
            "the endpoint is never returned"
        );
    }
    let devices = state(&c).await["devices"].clone();
    assert_eq!(devices.as_array().unwrap().len(), 1, "one per session");
    assert_eq!(devices[0]["current"], true);
    assert!(!devices.to_string().contains("notify.windows.com"));
    server.stop().await;
}

#[tokio::test]
async fn the_device_limit_holds_and_sessions_take_their_subscription_with_them() {
    let server = TestServer::start().await;
    let _fake = install_fake(
        &server,
        PushConfig {
            max_devices: 2,
            ..fast_config()
        },
    )
    .await;
    let owner = server.signed_in().await;
    let phone = server.signed_in().await;
    let tablet = server.signed_in().await;
    enable(&owner).await;
    let first = subscribe(&owner, &Subscriber::generate(), "owner").await;
    subscribe(&phone, &Subscriber::generate(), "phone").await;
    let r = tablet
        .post(
            "/api/v1/push/subscriptions",
            &subscription(&Subscriber::generate(), "tablet"),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.text());
    // Replacing within a session still works at the limit.
    let again = subscribe(&owner, &Subscriber::generate(), "owner2").await;
    assert_ne!(again["id"], first["id"]);
    let s = state(&owner).await;
    assert_eq!(s["devices"].as_array().unwrap().len(), 2);
    // Revoking the phone's session removes its subscription at once.
    let phone_session = phone.session_id.clone().unwrap();
    let r = owner
        .send(&owner.req("DELETE", &format!("/api/v1/auth/devices/{phone_session}")))
        .await;
    assert_eq!(r.status, 204);
    let s = state(&owner).await;
    let sessions: Vec<_> = s["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["sessionId"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(sessions, [owner.session_id.clone().unwrap()]);
    // Now the tablet fits; signing it out removes it again.
    subscribe(&tablet, &Subscriber::generate(), "tablet").await;
    let r = tablet
        .send(&tablet.req("POST", "/api/v1/auth/logout"))
        .await;
    assert_eq!(r.status, 204);
    assert_eq!(state(&owner).await["devices"].as_array().unwrap().len(), 1);
    // Deleting by id (any of the owner's devices), then not found.
    let id = again["id"].as_str().unwrap();
    let path = format!("/api/v1/push/subscriptions/{id}");
    assert_eq!(owner.send(&owner.req("DELETE", &path)).await.status, 204);
    assert_eq!(owner.send(&owner.req("DELETE", &path)).await.status, 404);
    assert_eq!(state(&owner).await["devices"], json!([]));
    server.stop().await;
}

#[tokio::test]
async fn a_rotated_session_keeps_its_subscription() {
    let server = TestServer::start().await;
    let _fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    enable(&c).await;
    let sub = subscribe(&c, &Subscriber::generate(), "rotating").await;
    let token = c
        .cookie
        .as_deref()
        .unwrap()
        .split_once('=')
        .unwrap()
        .1
        .to_owned();
    let rotated = server
        .state
        .auth
        .rotate_session(&token)
        .await
        .unwrap()
        .unwrap();
    let rows = server
        .store
        .read(|rx| rx.push_subscriptions().list())
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id.as_str(), sub["id"].as_str().unwrap());
    assert_eq!(rows[0].session_id, rotated.record.id);
    server.stop().await;
}

#[tokio::test]
async fn new_mail_arrives_encrypted_with_only_the_agreed_payload() {
    let server = TestServer::start().await;
    let fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    let key = enable(&c).await;
    let sub = Subscriber::generate();
    let device = subscribe(&c, &sub, "inbox").await;

    new_mail(&server, 2);
    let got = wait_for(&fake, 1).await;
    let push = &got[0];
    assert_eq!(plaintext(&sub, push), r#"{"v":1,"kind":"new_mail"}"#);
    assert_eq!(push.path, "/fcm/send/inbox");
    assert_eq!(push.header("ttl"), Some("43200"));
    assert_eq!(push.header("urgency"), Some("normal"));
    assert_eq!(push.header("topic"), Some("mail"));
    assert_eq!(push.header("content-encoding"), Some("aes128gcm"));
    let (claims, k) = push.vapid().expect("a valid VAPID token");
    assert_eq!(k, key);
    assert_eq!(claims.aud, "https://fcm.googleapis.com");
    assert_eq!(claims.sub, "mailto:push@offtray.invalid");
    let now = u64::try_from(server.now().as_millis() / 1000).unwrap();
    assert!(claims.exp > now && claims.exp <= now + 24 * 3600);

    // Bookkeeping: the device shows a success.
    let s = state_when(&c, |s| s["devices"][0]["lastSuccessAt"].is_string()).await;
    assert_eq!(s["devices"][0]["id"], device["id"]);

    // With includeCount, the count (after the window: coalescing).
    patch(&c, &json!({ "includeCount": true })).await;
    new_mail(&server, 3);
    let got = wait_for(&fake, 2).await;
    assert_eq!(
        plaintext(&sub, &got[1]),
        r#"{"v":1,"kind":"new_mail","count":3}"#
    );
    server.stop().await;
}

#[tokio::test]
async fn bursts_are_coalesced_into_one_push_per_window_with_the_total() {
    let server = TestServer::start().await;
    let fake = install_fake(
        &server,
        PushConfig {
            window: Duration::from_millis(1500),
            ..fast_config()
        },
    )
    .await;
    let c = server.signed_in().await;
    enable(&c).await;
    patch(&c, &json!({ "includeCount": true })).await;
    let sub = Subscriber::generate();
    subscribe(&c, &sub, "burst").await;

    new_mail(&server, 1);
    let got = wait_for(&fake, 1).await;
    assert_eq!(
        plaintext(&sub, &got[0]),
        r#"{"v":1,"kind":"new_mail","count":1}"#
    );
    for n in [2, 1, 4] {
        new_mail(&server, n);
    }
    // Still inside the window: nothing more yet.
    settle(&fake, 1, Duration::from_millis(500)).await;
    let got = wait_for(&fake, 2).await;
    assert_eq!(
        plaintext(&sub, &got[1]),
        r#"{"v":1,"kind":"new_mail","count":7}"#
    );
    settle(&fake, 2, Duration::from_millis(300)).await;
    server.stop().await;
}

#[tokio::test]
async fn quiet_hours_mute_and_the_master_switch_stop_pushes() {
    let server = TestServer::start().await;
    let fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    enable(&c).await;
    let sub = Subscriber::generate();
    subscribe(&c, &sub, "quiet").await;

    // The test clock is 2026-01-01T00:00Z; the owner's timezone is UTC by
    // default, then Tokyo (09:00 there).
    patch(&c, &json!({ "quietHours": { "start": 23, "end": 6 } })).await;
    new_mail(&server, 1);
    settle(&fake, 0, Duration::from_millis(400)).await;
    let r = c
        .send(
            &c.req("PATCH", "/api/v1/preferences")
                .json(&json!({ "timezone": "Asia/Tokyo" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    patch(&c, &json!({ "quietHours": { "start": 8, "end": 12 } })).await;
    new_mail(&server, 1);
    settle(&fake, 0, Duration::from_millis(400)).await;

    // Muted account: nothing; the other account still notifies.
    patch(
        &c,
        &json!({ "quietHours": null, "mutedAccountIds": [server.seed.account_a.to_string()] }),
    )
    .await;
    new_mail(&server, 1);
    settle(&fake, 0, Duration::from_millis(400)).await;
    server
        .engine
        .events
        .send(ServerEvent::NewMail {
            account_id: server.seed.account_b.clone(),
            count: 1,
        })
        .unwrap();
    let got = wait_for(&fake, 1).await;
    assert_eq!(plaintext(&sub, &got[0]), r#"{"v":1,"kind":"new_mail"}"#);

    // Master switch off: nothing.
    patch(&c, &json!({ "enabled": false, "mutedAccountIds": [] })).await;
    tokio::time::sleep(Duration::from_millis(700)).await; // past the window
    new_mail(&server, 1);
    settle(&fake, 1, Duration::from_millis(900)).await;
    server.stop().await;
}

#[tokio::test]
async fn gone_subscriptions_are_deleted_and_failures_retry_then_give_up() {
    let server = TestServer::start().await;
    let fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    enable(&c).await;
    let sub = Subscriber::generate();
    subscribe(&c, &sub, "flaky").await;

    // 503, then 429 with Retry-After 1, then accepted: three requests.
    fake.script(&[
        Answer::status(503),
        Answer {
            status: 429,
            retry_after: Some(1),
        },
    ]);
    new_mail(&server, 1);
    let got = wait_for(&fake, 3).await;
    assert_eq!(plaintext(&sub, &got[2]), r#"{"v":1,"kind":"new_mail"}"#);
    let s = state_when(&c, |s| s["devices"][0]["lastSuccessAt"].is_string()).await;
    assert!(s["devices"][0]["lastFailureAt"].is_string());

    // A push service that keeps failing: max_attempts tries, then silence.
    fake.clear();
    fake.set_default(Some(Answer::status(500)));
    tokio::time::sleep(Duration::from_millis(700)).await; // past the window
    new_mail(&server, 1);
    wait_for(&fake, 4).await;
    settle(&fake, 4, Duration::from_millis(1200)).await;
    assert_eq!(state(&c).await["devices"].as_array().unwrap().len(), 1);

    // 410: the subscription is deleted.
    fake.clear();
    fake.set_default(Some(Answer::status(410)));
    new_mail(&server, 1);
    wait_for(&fake, 1).await;
    state_when(&c, |s| s["devices"] == json!([])).await;
    new_mail(&server, 1);
    settle(&fake, 1, Duration::from_millis(900)).await;
    server.stop().await;
}

#[tokio::test]
async fn the_test_push_goes_to_this_device_only_and_is_rate_limited() {
    let server = TestServer::start().await;
    let fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    let other = server.signed_in().await;
    enable(&c).await;
    let r = c.send(&c.req("POST", "/api/v1/push/test")).await;
    assert_eq!(r.status, 409, "no subscription yet");
    let sub = Subscriber::generate();
    let device = subscribe(&c, &sub, "mine").await;
    subscribe(&other, &Subscriber::generate(), "theirs").await;

    let r = c.send(&c.req("POST", "/api/v1/push/test")).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(
        r.json(),
        json!({ "results": [{ "subscriptionId": device["id"], "outcome": "delivered" }] })
    );
    let got = fake.received();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].path, "/fcm/send/mine");
    assert_eq!(plaintext(&sub, &got[0]), r#"{"v":1,"kind":"test"}"#);
    assert_eq!(got[0].header("ttl"), Some("300"));
    assert_eq!(got[0].header("topic"), None);

    // Quiet hours and the master switch do not apply to a test.
    patch(&c, &json!({ "enabled": false })).await;
    fake.set_default(Some(Answer::status(410)));
    let r = c.send(&c.req("POST", "/api/v1/push/test")).await;
    assert_eq!(r.json()["results"][0]["outcome"], "removed");
    assert_eq!(state(&c).await["devices"].as_array().unwrap().len(), 1);
    subscribe(&c, &sub, "mine-again").await;
    let r = c.send(&c.req("POST", "/api/v1/push/test")).await;
    assert_eq!(r.status, 429, "three tests per 20 s");
    server.stop().await;
}
