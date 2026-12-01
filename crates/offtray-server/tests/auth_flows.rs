//! Owner setup, pairing, recovery, passkeys, bootstrap, fixation, devices,
//! host configuration and the event stream's session handling.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

#[path = "support/authenticator.rs"]
mod authenticator;
mod common;

use std::time::Duration;

use authenticator::{Alg, SoftAuthenticator};
use common::{BOOTSTRAP, Client, Options, REMOTE_ORIGIN, TestServer};
use offtray_contracts::api::ServerMode;
use serde_json::{Map, Value, json};

const WAIT: Duration = Duration::from_secs(5);

fn desktop() -> Options {
    Options {
        mode: ServerMode::DesktopHost,
        ..Options::default()
    }
}

fn remote() -> Options {
    Options {
        remote_origin: true,
        ..Options::default()
    }
}

async fn meta(c: &Client) -> Value {
    c.get("/api/v1/meta").await.json()
}

#[tokio::test]
async fn owner_setup_end_to_end() {
    let server = TestServer::start().await;
    let mut owner = server.client();
    assert_eq!(meta(&owner).await["setup"], "needs_owner");
    let code = server.setup_code().await;

    // Codes are case-insensitive and ignore `-` and whitespace.
    let sloppy = format!(" {} ", code.to_lowercase().replace('-', " "));
    let r = owner.enroll(&sloppy, "Laptop").await;
    assert_eq!(r.status, 200, "{}", r.text());
    let info = r.json();
    assert_eq!(info["kind"], "browser");
    assert_eq!(info["deviceName"], "Laptop");
    assert_eq!(info["mode"], "headless");
    assert!(info["csrfToken"].as_str().unwrap().len() >= 43);
    let cookie = r.header("set-cookie").unwrap();
    assert!(cookie.starts_with("offtray_session="));
    for attr in ["Path=/", "HttpOnly", "SameSite=Strict"] {
        assert!(cookie.contains(attr), "{cookie}");
    }
    assert!(!cookie.contains("Secure") && !cookie.contains("Domain"));

    assert_eq!(meta(&owner).await["setup"], "ready");
    assert_eq!(owner.get("/api/v1/auth/session").await.status, 200);

    // The setup code was single use; once owned, a setup-format code is a 409.
    let mut second = server.client();
    let r = second.enroll(&code, "Other").await;
    assert_eq!(r.status, 409, "{}", r.text());
    assert_eq!(r.code(), "conflict");
    let fresh = server.setup_code().await;
    let r = second.enroll(&fresh, "Other").await;
    assert_eq!(r.status, 409, "setup codes never work after enrolment");
    server.stop().await;
}

#[tokio::test]
async fn wrong_used_or_expired_setup_codes_are_401() {
    let server = TestServer::start().await;
    let mut c = server.client();
    let _code = server.setup_code().await;
    let r = c.enroll("AAAA-BBBB-CCCC-DDDD-EEEE", "Laptop").await;
    assert_eq!(r.status, 401);
    assert_eq!(r.code(), "unauthenticated");
    let r = c.enroll("not a code at all", "Laptop").await;
    assert_eq!(r.status, 401);
    // Expired after 24 hours.
    let code = server.setup_code().await;
    server.advance(Duration::from_hours(24) + Duration::from_secs(1));
    let r = c.enroll(&code, "Laptop").await;
    assert_eq!(r.status, 401, "{}", r.text());
    assert_eq!(meta(&c).await["setup"], "needs_owner");
    // A new code replaces the old one.
    let old = server.setup_code().await;
    let new = server.setup_code().await;
    assert_eq!(c.enroll(&old, "Laptop").await.status, 401);
    assert_eq!(c.enroll(&new, "Laptop").await.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn pairing_codes() {
    let server = TestServer::start().await;
    let owner = server.signed_in().await;

    // Mint, use on a second client, then it is spent.
    let r = owner
        .send(&owner.req("POST", "/api/v1/auth/pairing-codes"))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let code = r.json()["code"].as_str().unwrap().to_owned();
    assert_eq!(code.len(), 14, "{code}");
    let mut phone = server.client();
    let r = phone.enroll(&code, "Phone").await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(
        phone.get("/api/v1/auth/session").await.json()["deviceName"],
        "Phone"
    );
    let mut tablet = server.client();
    assert_eq!(tablet.enroll(&code, "Tablet").await.status, 401);

    // Cancel.
    let code = owner
        .send(&owner.req("POST", "/api/v1/auth/pairing-codes"))
        .await
        .json()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let r = owner
        .send(&owner.req("DELETE", "/api/v1/auth/pairing-codes"))
        .await;
    assert_eq!(r.status, 204);
    assert_eq!(tablet.enroll(&code, "Tablet").await.status, 401);

    // A new code invalidates the previous one.
    let first = owner
        .send(&owner.req("POST", "/api/v1/auth/pairing-codes"))
        .await
        .json()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let second = owner
        .send(&owner.req("POST", "/api/v1/auth/pairing-codes"))
        .await
        .json()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(tablet.enroll(&first, "Tablet").await.status, 401);
    assert_eq!(tablet.enroll(&second, "Tablet").await.status, 200);

    // Expiry after 10 minutes.
    let code = owner
        .send(&owner.req("POST", "/api/v1/auth/pairing-codes"))
        .await
        .json()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    server.advance(Duration::from_mins(10) + Duration::from_secs(1));
    let mut late = server.client();
    assert_eq!(late.enroll(&code, "Late").await.status, 401);

    // Security review F-06: wrong guesses never burn the code (the routes
    // are rate limited instead), so nobody can deny the owner a pairing.
    let mut owner = owner;
    owner.refresh().await;
    let code = owner
        .send(&owner.req("POST", "/api/v1/auth/pairing-codes"))
        .await
        .json()["code"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut attacker = server.client();
    for i in 0..20 {
        let r = attacker
            .enroll(&format!("ZZZZ-ZZZZ-ZZ{i:02}"), "Guess")
            .await;
        assert_eq!(r.status, 401);
    }
    assert_eq!(late.enroll(&code, "Late").await.status, 200, "still valid");
    server.stop().await;
}

/// Security review F-01: minting a pairing code or registering a passkey
/// needs a recent sign-in, and a session signed in with a pairing code
/// inherits the minter's sign-in time (it never launders freshness).
#[tokio::test]
async fn pairing_and_passkeys_need_and_never_renew_a_recent_sign_in() {
    let server = TestServer::start().await;
    let mut owner = server.signed_in().await;
    // 50 minutes in, the owner pairs a tablet.
    server.advance(Duration::from_mins(50));
    let code = owner
        .send(&owner.req("POST", "/api/v1/auth/pairing-codes"))
        .await;
    assert_eq!(code.status, 200, "{}", code.text());
    let code = code.json()["code"].as_str().unwrap().to_owned();
    let mut tablet = server.client();
    assert_eq!(tablet.enroll(&code, "Tablet").await.status, 200);
    // The tablet is as fresh as the owner, no fresher.
    assert_eq!(
        tablet
            .send(&tablet.req("POST", "/api/v1/auth/recovery-codes"))
            .await
            .status,
        200
    );
    server.advance(Duration::from_mins(11));
    for c in [&owner, &tablet] {
        for (method, path) in [
            ("POST", "/api/v1/auth/recovery-codes"),
            ("POST", "/api/v1/auth/pairing-codes"),
            ("POST", "/api/v1/auth/passkeys/register/options"),
        ] {
            let r = c.send(&c.req(method, path)).await;
            assert!(
                r.status == 403 || (r.status == 412 && path.contains("passkeys")),
                "{method} {path}: {}",
                r.status
            );
            if r.status == 403 {
                assert_eq!(r.code(), "forbidden");
            }
        }
    }
    // Still signed in for everything else.
    assert_eq!(owner.refresh().await.status, 200);
    assert_eq!(tablet.get("/api/v1/auth/devices").await.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn enrolment_is_rate_limited_with_retry_after() {
    let server = TestServer::with(Options {
        real_limits: true,
        ..Options::default()
    })
    .await;
    let _code = server.setup_code().await;
    let mut c = server.client();
    let mut last = None;
    for _ in 0..6 {
        last = Some(c.enroll("AAAA-BBBB-CCCC-DDDD-EEEE", "x").await);
    }
    let r = last.unwrap();
    assert_eq!(r.status, 429);
    assert_eq!(r.code(), "rate_limited");
    let secs = r.json()["error"]["retryAfterSeconds"].as_u64().unwrap();
    assert!((1..=60).contains(&secs), "{secs}");
    server.advance(Duration::from_secs(secs));
    let r = c.enroll("AAAA-BBBB-CCCC-DDDD-EEEE", "x").await;
    assert_eq!(r.status, 401, "allowed again after the wait");
    server.stop().await;
}

#[tokio::test]
async fn recovery_codes() {
    let server = TestServer::start().await;
    let owner = server.signed_in().await;
    let status = owner.get("/api/v1/auth/recovery-codes").await.json();
    assert_eq!(status["remaining"], 0);
    assert_eq!(meta(&owner).await["auth"]["recoveryCode"], false);

    let r = owner
        .send(&owner.req("POST", "/api/v1/auth/recovery-codes"))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let codes: Vec<String> = r.json()["codes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(codes.len(), 10);
    // Shown once: the status never contains them.
    let status = owner.get("/api/v1/auth/recovery-codes").await;
    assert_eq!(status.json()["remaining"], 10);
    assert!(codes.iter().all(|c| !status.text().contains(c.as_str())));
    assert_eq!(meta(&owner).await["auth"]["recoveryCode"], true);

    let sign_in = |code: String| {
        let c = server.client();
        async move {
            c.post(
                "/api/v1/auth/recovery",
                &json!({ "code": code, "deviceName": "Recovered" }),
            )
            .await
        }
    };
    let r = sign_in(codes[0].to_lowercase()).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["kind"], "browser");
    assert_eq!(sign_in(codes[0].clone()).await.status, 401, "single use");
    assert_eq!(
        owner.get("/api/v1/auth/recovery-codes").await.json()["remaining"],
        9
    );

    // Regenerating invalidates every earlier code.
    let fresh = owner
        .send(&owner.req("POST", "/api/v1/auth/recovery-codes"))
        .await
        .json();
    assert_eq!(sign_in(codes[1].clone()).await.status, 401);
    let new_code = fresh["codes"][0].as_str().unwrap().to_owned();
    assert_eq!(sign_in(new_code).await.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn bootstrap_exchange_is_single_use_and_never_locks() {
    let server = TestServer::with(desktop()).await;
    let c = server.client();
    let body = json!({ "bootstrapSecret": BOOTSTRAP, "deviceName": "This Mac" });
    let r = c.post("/api/v1/auth/desktop/exchange", &body).await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["kind"], "desktop");
    assert_eq!(r.json()["mode"], "desktop-host");
    assert!(
        r.header("set-cookie")
            .unwrap()
            .starts_with("offtray_session=")
    );
    // Replay.
    let r = c.post("/api/v1/auth/desktop/exchange", &body).await;
    assert_eq!(r.status, 401);
    server.stop().await;

    // Security review F-06: wrong attempts never lock the secret (another
    // local process could otherwise deny the app its sign-in).
    let server = TestServer::with(desktop()).await;
    let c = server.client();
    for _ in 0..10 {
        let r = c
            .post(
                "/api/v1/auth/desktop/exchange",
                &json!({ "bootstrapSecret": "x".repeat(43), "deviceName": "Mac" }),
            )
            .await;
        assert_eq!(r.status, 401);
    }
    let r = c.post("/api/v1/auth/desktop/exchange", &body).await;
    assert_eq!(r.status, 200, "still usable: {}", r.text());
    server.stop().await;

    // Headless servers have no bootstrap secret at all.
    let server = TestServer::start().await;
    let r = server
        .client()
        .post("/api/v1/auth/desktop/exchange", &body)
        .await;
    assert_eq!(r.status, 401);
    server.stop().await;
}

#[tokio::test]
async fn a_preset_cookie_is_never_adopted() {
    let server = TestServer::start().await;
    let attacker_value = "AttackerChosenValue0123456789abcdefghijklmnop";
    let mut victim = server.client();
    victim.cookie = Some(format!("offtray_session={attacker_value}"));
    let code = server.setup_code().await;
    let r = victim.enroll(&code, "Victim").await;
    assert_eq!(r.status, 200);
    let set = r.header("set-cookie").unwrap();
    assert!(!set.contains(attacker_value));
    let mut planted = server.client();
    planted.cookie = Some(format!("offtray_session={attacker_value}"));
    assert_eq!(planted.get("/api/v1/auth/session").await.status, 401);
    assert_eq!(victim.get("/api/v1/auth/session").await.status, 200);

    // Signing in again replaces (revokes) the session the client presented.
    let old = victim.clone();
    let pairing = server.state.auth.codes.mint_pairing(None).await.unwrap();
    let r = victim.enroll(pairing.code.expose(), "Victim").await;
    assert_eq!(r.status, 200);
    assert_eq!(old.get("/api/v1/auth/session").await.status, 401);
    assert_eq!(victim.get("/api/v1/auth/session").await.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn devices_and_revocation() {
    let server = TestServer::start().await;
    let owner = server.signed_in().await;
    let phone = server.signed_in().await;
    let list = owner.get("/api/v1/auth/devices").await.json();
    let items = list["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items.iter().filter(|d| d["current"] == true).count(), 1);
    let phone_id = phone.session_id.clone().unwrap();
    assert!(items.iter().any(|d| d["id"] == phone_id.as_str()));

    let r = owner
        .send(&owner.req("DELETE", &format!("/api/v1/auth/devices/{phone_id}")))
        .await;
    assert_eq!(r.status, 204);
    assert_eq!(phone.get("/api/v1/auth/session").await.status, 401);
    assert_eq!(
        owner.get("/api/v1/auth/devices").await.json()["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // Revoking oneself clears the cookie.
    let me = owner.session_id.clone().unwrap();
    let r = owner
        .send(&owner.req("DELETE", &format!("/api/v1/auth/devices/{me}")))
        .await;
    assert_eq!(r.status, 204);
    assert!(r.header("set-cookie").unwrap().contains("Max-Age=0"));
    assert_eq!(owner.get("/api/v1/auth/session").await.status, 401);
    server.stop().await;
}

#[tokio::test]
async fn logout_and_revocation_end_the_event_stream() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let mut stream = c.events().await;
    assert_eq!(stream.status, 200);
    assert_eq!(stream.header("content-type"), Some("text/event-stream"));
    let hello = stream.next_event(WAIT).await.unwrap();
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["apiVersion"], "v1");

    // Engine events are forwarded.
    server
        .engine
        .events
        .send(offtray_contracts::events::ServerEvent::NewMail {
            account_id: server.seed.account_a.clone(),
            count: 2,
        })
        .unwrap();
    let ev = stream.next_event(WAIT).await.unwrap();
    assert_eq!(ev["type"], "new_mail");

    let r = c.send(&c.req("POST", "/api/v1/auth/logout")).await;
    assert_eq!(r.status, 204);
    assert!(r.header("set-cookie").unwrap().contains("Max-Age=0"));
    let ended = stream.next_event(WAIT).await.unwrap();
    assert_eq!(ended["type"], "session_ended");
    assert!(
        stream.next(WAIT).await.is_none(),
        "closed after session_ended"
    );

    // Revocation from another device does the same.
    let victim = server.signed_in().await;
    let other = server.signed_in().await;
    let mut stream = victim.events().await;
    assert_eq!(stream.next_event(WAIT).await.unwrap()["type"], "hello");
    let id = victim.session_id.clone().unwrap();
    let r = other
        .send(&other.req("DELETE", &format!("/api/v1/auth/devices/{id}")))
        .await;
    assert_eq!(r.status, 204);
    assert_eq!(
        stream.next_event(WAIT).await.unwrap()["type"],
        "session_ended"
    );
    assert!(stream.next(WAIT).await.is_none());

    // Without a session or from a foreign origin: refused.
    let anon = server.client();
    let s = anon.events().await;
    assert_eq!(s.status, 401);
    let fresh = server.signed_in().await;
    let req = fresh
        .req("GET", "/api/v1/events")
        .header("Origin", "http://evil.example");
    let s = common::http::SseStream::open(server.addr, &req).await;
    assert_eq!(s.status, 403);
    server.stop().await;
}

#[tokio::test]
async fn event_streams_are_capped_per_session() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let mut open = Vec::new();
    for _ in 0..offtray_server::state::MAX_STREAMS_PER_SESSION {
        let s = c.events().await;
        assert_eq!(s.status, 200);
        open.push(s);
    }
    let extra = c.events().await;
    assert_eq!(extra.status, 429);
    drop(open);
    // Slots come back when streams close.
    let mut ok = false;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(20)).await;
        if c.events().await.status == 200 {
            ok = true;
            break;
        }
    }
    assert!(ok);
    server.stop().await;
}

#[tokio::test]
async fn sensitive_changes_need_a_recent_sign_in() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let host = json!({ "origins": [], "relyingPartyId": null });
    let put = c.req("PUT", "/api/v1/host").json(&host);
    assert_eq!(c.send(&put).await.status, 200);
    server.advance(crate::recent() + Duration::from_secs(1));
    for req in [
        put.clone(),
        c.req("POST", "/api/v1/auth/recovery-codes"),
        c.req("DELETE", "/api/v1/auth/passkeys/some-passkey"),
        c.req(
            "DELETE",
            &format!("/api/v1/accounts/{}", server.seed.account_a),
        ),
    ] {
        let r = c.send(&req).await;
        assert_eq!(r.status, 403, "{} {}", req.method, req.target);
        assert_eq!(r.code(), "forbidden");
    }
    // A fresh sign-in on the same device is enough.
    let c2 = server.signed_in().await;
    assert_eq!(
        c2.send(&c2.req("PUT", "/api/v1/host").json(&host))
            .await
            .status,
        200
    );
    server.stop().await;

    // Desktop sessions (the app's bootstrap exchange) are always allowed.
    let server = TestServer::with(desktop()).await;
    let mut app = server.client();
    let r = app
        .post(
            "/api/v1/auth/desktop/exchange",
            &json!({ "bootstrapSecret": BOOTSTRAP, "deviceName": "This Mac" }),
        )
        .await;
    app.adopt(&r);
    server.advance(Duration::from_hours(48));
    assert_eq!(app.refresh().await.status, 200);
    let r = app
        .send(&app.req("POST", "/api/v1/auth/recovery-codes"))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    server.stop().await;
}

fn recent() -> Duration {
    offtray_server::auth::SENSITIVE_WINDOW
}

fn options_of(r: &common::http::Resp) -> (String, Map<String, Value>) {
    let v = r.json();
    (
        v["challengeId"].as_str().unwrap().to_owned(),
        v["options"].as_object().unwrap().clone(),
    )
}

#[tokio::test]
async fn passkeys_on_a_registered_https_origin() {
    let server = TestServer::with(remote()).await;
    let mut owner = server.remote_client();

    // Loopback: passkeys are not available (412).
    let local = server.client();
    let m = meta(&local).await;
    assert_eq!(m["auth"]["passkeysAvailable"], false);
    let r = local
        .post("/api/v1/auth/passkeys/login/options", &json!({}))
        .await;
    assert_eq!(r.status, 412);
    assert_eq!(r.code(), "precondition_failed");

    // The registered origin: available, none registered yet.
    let m = meta(&owner).await;
    assert_eq!(m["auth"]["passkeysAvailable"], true);
    assert_eq!(m["auth"]["passkeys"], false);

    // Enrol through the HTTPS origin: `__Host-` + `Secure` cookie, HSTS.
    let code = server.setup_code().await;
    let r = owner.enroll(&code, "Laptop").await;
    assert_eq!(r.status, 200, "{}", r.text());
    let cookie = r.header("set-cookie").unwrap();
    assert!(cookie.starts_with("__Host-offtray_session="), "{cookie}");
    assert!(cookie.contains("; Secure"));
    assert!(r.header("strict-transport-security").is_some());
    assert!(
        local
            .get("/healthz")
            .await
            .header("strict-transport-security")
            .is_none()
    );

    // Register a passkey with the software authenticator.
    let r = owner
        .send(&owner.req("POST", "/api/v1/auth/passkeys/register/options"))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let (challenge, options) = options_of(&r);
    let mut auth = SoftAuthenticator::new(Alg::Es256);
    let credential = auth.create(&options, REMOTE_ORIGIN);
    let old = owner.clone();
    let r = owner
        .post(
            "/api/v1/auth/passkeys/register/verify",
            &json!({ "challengeId": challenge, "name": "Laptop key", "credential": credential }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let passkey = r.json()["passkey"].clone();
    assert_eq!(passkey["name"], "Laptop key");
    // The session was rotated: the response carries the new session token
    // (issued nowhere else); the old token no longer works.
    assert_ne!(
        r.json()["session"]["csrfToken"].as_str(),
        old.csrf.as_deref()
    );
    owner.adopt(&r);
    assert_eq!(old.get("/api/v1/auth/session").await.status, 401);
    assert_eq!(owner.refresh().await.status, 200);
    let list = owner.get("/api/v1/auth/passkeys").await.json();
    assert_eq!(list["items"][0]["id"], passkey["id"]);
    assert_eq!(meta(&owner).await["auth"]["passkeys"], true);

    // Sign in on another device of the same origin.
    let mut phone = server.remote_client();
    let r = phone
        .post("/api/v1/auth/passkeys/login/options", &json!({}))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let (challenge, options) = options_of(&r);
    let assertion = auth.get(&options, REMOTE_ORIGIN);
    let r = phone
        .post(
            "/api/v1/auth/passkeys/login/verify",
            &json!({ "challengeId": challenge, "deviceName": "Phone", "credential": assertion }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    phone.adopt(&r);
    assert_eq!(
        phone.get("/api/v1/auth/session").await.json()["deviceName"],
        "Phone"
    );

    // A replayed assertion is refused.
    let r = server
        .remote_client()
        .post(
            "/api/v1/auth/passkeys/login/verify",
            &json!({ "challengeId": challenge, "deviceName": "Replay", "credential": assertion }),
        )
        .await;
    assert_eq!(r.status, 401);

    // Last-passkey rule (headless): refused without recovery codes.
    let id = passkey["id"].as_str().unwrap().to_owned();
    let del = owner.req("DELETE", &format!("/api/v1/auth/passkeys/{id}"));
    let r = owner.send(&del).await;
    assert_eq!(r.status, 409, "{}", r.text());
    assert_eq!(
        owner
            .send(&owner.req("POST", "/api/v1/auth/recovery-codes"))
            .await
            .status,
        200
    );

    // Changing the relying-party ID deletes the passkeys registered under it.
    let r = owner
        .send(&owner.req("PUT", "/api/v1/host").json(&json!({
            "origins": [REMOTE_ORIGIN],
            "relyingPartyId": "example.test",
        })))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.json()["relyingPartyId"], "example.test");
    assert_eq!(
        owner.get("/api/v1/auth/passkeys").await.json()["items"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
    assert_eq!(meta(&owner).await["auth"]["passkeys"], false);
    let events = server
        .store
        .read(|rx| rx.security_events().list(100, None))
        .await
        .unwrap();
    let changed = events
        .iter()
        .find(|e| e.kind == "host_config_changed")
        .unwrap();
    assert_eq!(changed.detail["passkeysInvalidated"], 1);
    server.stop().await;
}

#[tokio::test]
async fn host_configuration_rules() {
    let server = TestServer::with(remote()).await;
    let mut owner = server.remote_client();
    let code = server.setup_code().await;
    assert_eq!(owner.enroll(&code, "Laptop").await.status, 200);

    // Invalid values: 400 with the field path, nothing echoed.
    for (body, path) in [
        (
            json!({ "origins": ["http://plain.example.test"], "relyingPartyId": null }),
            "origins.0",
        ),
        (
            json!({ "origins": ["https://127.0.0.1"], "relyingPartyId": null }),
            "origins.0",
        ),
        (
            json!({ "origins": [REMOTE_ORIGIN], "relyingPartyId": "other.example" }),
            "origins.0",
        ),
        (
            json!({ "origins": [], "relyingPartyId": "example.test" }),
            "relyingPartyId",
        ),
    ] {
        let r = owner
            .send(&owner.req("PUT", "/api/v1/host").json(&body))
            .await;
        assert_eq!(r.status, 400, "{body}: {}", r.text());
        assert_eq!(
            r.json()["error"]["details"][0]["path"],
            path,
            "{}",
            r.text()
        );
    }
    // Removing the origin this request came through is refused.
    let r = owner
        .send(&owner.req("PUT", "/api/v1/host").json(&json!({
            "origins": ["https://other.example.test"],
            "relyingPartyId": null,
        })))
        .await;
    assert_eq!(r.status, 409);
    // The Host allowlist follows the configuration at once.
    let r = owner
        .send(&owner.req("PUT", "/api/v1/host").json(&json!({
            "origins": [REMOTE_ORIGIN, "https://second.example.test:8443"],
            "relyingPartyId": null,
        })))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let second = Client::new(
        server.addr,
        "second.example.test:8443",
        "https://second.example.test:8443",
        true,
    );
    assert_eq!(second.get("/api/v1/meta").await.status, 200);
    let cfg = owner.get("/api/v1/host").await.json();
    assert_eq!(cfg["listen"]["loopbackOnly"], true);
    assert_eq!(cfg["origins"].as_array().unwrap().len(), 2);
    // The OAuth redirect follows the request's origin.
    let redirect = owner.get("/api/v1/oauth/redirect-uri").await.json();
    assert_eq!(
        redirect["redirectUri"],
        format!("{REMOTE_ORIGIN}/api/v1/oauth/callback")
    );
    let local = server.signed_in().await;
    assert_eq!(
        local.get("/api/v1/oauth/redirect-uri").await.json()["redirectUri"],
        format!("http://127.0.0.1:{}/api/v1/oauth/callback", server.port)
    );
    owner.refresh().await;
    server.stop().await;
}

#[tokio::test]
async fn every_auth_event_is_recorded_without_secrets() {
    let server = TestServer::start().await;
    let code = server.setup_code().await;
    let mut c = server.client();
    assert_eq!(c.enroll("AAAA-BBBB-CCCC-DDDD-EEEE", "x").await.status, 401);
    assert_eq!(c.enroll(&code, "Laptop").await.status, 200);
    let pairing = c
        .send(&c.req("POST", "/api/v1/auth/pairing-codes"))
        .await
        .json();
    let rec = c
        .send(&c.req("POST", "/api/v1/auth/recovery-codes"))
        .await
        .json();
    assert_eq!(
        c.send(&c.req("POST", "/api/v1/auth/logout")).await.status,
        204
    );
    let events = server
        .store
        .read(|rx| rx.security_events().list(100, None))
        .await
        .unwrap();
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();
    for k in [
        "enrollment_failed",
        "session_created",
        "pairing_code_issued",
        "recovery_codes_generated",
        "session_revoked",
    ] {
        assert!(kinds.contains(&k), "{k} missing in {kinds:?}");
    }
    let dump = format!("{events:?}");
    let pairing_code = pairing["code"].as_str().unwrap();
    for secret in [
        code.as_str(),
        pairing_code,
        rec["codes"][0].as_str().unwrap(),
    ] {
        assert!(!dump.contains(secret));
        assert!(!dump.contains(&secret.replace('-', "")));
    }
    assert!(!dump.contains(c.csrf.as_deref().unwrap()));
    server.stop().await;
}

/// Security review I-9: a new desktop bootstrap exchange revokes the desktop
/// sessions of earlier server starts (dead app instances); browser sessions
/// are untouched.
#[tokio::test]
async fn a_new_desktop_exchange_revokes_earlier_desktop_sessions() {
    use offtray_contracts::api::DeviceKind;
    let server = TestServer::with(desktop()).await;
    let old = server
        .state
        .auth
        .create_session(DeviceKind::Desktop, "This Mac")
        .await
        .unwrap();
    let browser = server
        .state
        .auth
        .create_session(DeviceKind::Browser, "Laptop")
        .await
        .unwrap();
    let c = server.client();
    let r = c
        .post(
            "/api/v1/auth/desktop/exchange",
            &json!({ "bootstrapSecret": BOOTSTRAP, "deviceName": "This Mac" }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let valid = |t: String| {
        let s = &server.state;
        async move { s.auth.sessions.validate(&t).await.unwrap().is_valid() }
    };
    assert!(
        !valid(old.token.expose().to_owned()).await,
        "the old desktop session is gone"
    );
    assert!(
        valid(browser.token.expose().to_owned()).await,
        "browsers keep theirs"
    );
    let events = server
        .store
        .read(|rx| rx.security_events().list(50, None))
        .await
        .unwrap();
    assert!(events.iter().any(|e| e.kind == "session_revoked"));
    server.stop().await;
}
