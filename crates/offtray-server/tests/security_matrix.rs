//! Table-driven security matrix over every route of `ROUTES`, against a
//! real server on a loopback socket with real storage and security crates
//! and an engine double.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::time::Duration;

use common::http::{Req, send_raw};
use common::routes::{sample, sample_params, with_param};
use common::{Client, Options, Seed, TestServer};
use offtray_contracts::routes::{Method, ROUTES, Route, RouteAuth, RouteName};
use offtray_server::http::dispatch::body_kind;
use offtray_server::http::request::{BodyKind, NO_BODY_LIMIT};

/// The sample request of `route` as `client` would send it.
fn build(client: &Client, route: &Route, seed: &Seed) -> Req {
    let s = sample(route, seed);
    let mut req = client.req(s.method, &s.path);
    if s.method == "GET" {
        req = req.header("Sec-Fetch-Site", "same-origin");
    }
    if let Some(b) = &s.body {
        req = req.json(b);
    }
    if let Some(raw) = s.raw {
        req = req
            .header("Content-Type", "application/octet-stream")
            .header("X-Filename", "notes.txt")
            .body(raw);
    }
    req
}

fn session_routes() -> impl Iterator<Item = &'static Route> {
    ROUTES.iter().filter(|r| r.auth == RouteAuth::Session)
}

async fn expect(client: &Client, req: &Req, status: u16, code: &str, what: &str) {
    let r = client.send(req).await;
    assert_eq!(
        r.status,
        status,
        "{what}: {} {} -> {}",
        req.method,
        req.target,
        r.text()
    );
    if !code.is_empty() {
        assert_eq!(r.code(), code, "{what}: {} {}", req.method, req.target);
        assert!(
            r.json()["error"]["requestId"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        );
    }
}

#[tokio::test]
async fn anonymous_requests_to_session_routes_are_401() {
    let server = TestServer::start().await;
    let anon = server.client();
    for route in session_routes() {
        let req = build(&anon, route, &server.seed);
        expect(&anon, &req, 401, "unauthenticated", "anonymous").await;
    }
    // A cookie that is not a session (garbage, wrong name, tossed twice).
    let mut forged = server.client();
    for cookie in [
        "offtray_session=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        "offtray_session=not a token",
        "__Host-offtray_session=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
    ] {
        forged.cookie = Some(cookie.to_owned());
        let req = build(&forged, RouteName::GetSession.route(), &server.seed);
        expect(&forged, &req, 401, "unauthenticated", cookie).await;
    }
    server.stop().await;
}

#[tokio::test]
async fn expired_idle_and_revoked_sessions_are_401() {
    // Absolute expiry (30 days): stay active every 6 days until day 30.
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    for _ in 0..4 {
        server.advance(Duration::from_hours(6 * 24));
        let r = c.get("/api/v1/auth/session").await;
        assert_eq!(r.status, 200, "still valid while active");
    }
    // Day 30 plus a second: past the absolute expiry, not idle.
    server.advance(Duration::from_hours(6 * 24) + Duration::from_secs(1));
    for route in session_routes() {
        let req = build(&c, route, &server.seed);
        expect(&c, &req, 401, "unauthenticated", "expired").await;
    }
    server.stop().await;

    // Idle timeout (7 days without a request).
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    server.advance(Duration::from_hours(7 * 24) + Duration::from_secs(1));
    for route in session_routes() {
        let req = build(&c, route, &server.seed);
        expect(&c, &req, 401, "unauthenticated", "idle").await;
    }
    server.stop().await;

    // Revoked (signed out from another device).
    let server = TestServer::start().await;
    let victim = server.signed_in().await;
    let other = server.signed_in().await;
    let r = other
        .send(&other.req(
            "DELETE",
            &format!(
                "/api/v1/auth/devices/{}",
                victim.session_id.as_deref().unwrap()
            ),
        ))
        .await;
    assert_eq!(r.status, 204, "{}", r.text());
    for route in session_routes() {
        let req = build(&victim, route, &server.seed);
        expect(&victim, &req, 401, "unauthenticated", "revoked").await;
    }
    server.stop().await;
}

/// Security review F-02: the cookie alone never authenticates. Every
/// session route, GET and the event stream included, also needs the
/// session token header; without it, or with a wrong, foreign or repeated
/// one, the answer is `401 unauthenticated`.
#[tokio::test]
async fn a_cookie_without_its_session_token_is_401_on_every_session_route() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let other = server.signed_in().await;
    for route in session_routes() {
        assert!(route.requires_csrf());
        let base = build(&c, route, &server.seed);
        for (what, req) in [
            ("cookie only", base.clone().without("X-CSRF-Token")),
            ("wrong token", base.clone().set("X-CSRF-Token", "AAAA")),
            (
                "another session's token",
                base.clone()
                    .set("X-CSRF-Token", other.csrf.as_deref().unwrap()),
            ),
            (
                "repeated token header",
                base.clone()
                    .without("X-CSRF-Token")
                    .header("X-CSRF-Token", c.csrf.as_deref().unwrap())
                    .header("X-CSRF-Token", c.csrf.as_deref().unwrap()),
            ),
        ] {
            expect(&c, &req, 401, "unauthenticated", what).await;
        }
    }
    // A cookie-only request cannot obtain the token either.
    let mut cookie_only = c.clone();
    cookie_only.csrf = None;
    let r = cookie_only.get("/api/v1/auth/session").await;
    assert_eq!(r.status, 401);
    assert!(!r.text().contains("csrfToken"));
    server.stop().await;
}

#[tokio::test]
async fn wrong_missing_or_null_origin_is_403_on_every_non_get_route() {
    let server = TestServer::with(Options {
        mode: offtray_contracts::api::ServerMode::DesktopHost,
        ..Options::default()
    })
    .await;
    let c = server.signed_in().await;
    let port = server.port;
    let bad_origins = [
        "null".to_owned(),
        "http://evil.example".to_owned(),
        format!("http://127.0.0.1:{}", port + 1),
        format!("https://127.0.0.1:{port}"),
        format!("http://127.0.0.1:{port}/"),
        format!("http://localhost.:{port}"),
        format!("http://127.0.0.1.:{port}"),
        "https://mail.example.test".to_owned(),
    ];
    for route in ROUTES.iter().filter(|r| r.method != Method::Get) {
        let base = build(&c, route, &server.seed);
        expect(
            &c,
            &base.clone().without("Origin"),
            403,
            "origin_rejected",
            "missing origin",
        )
        .await;
        for o in &bad_origins {
            expect(
                &c,
                &base.clone().set("Origin", o),
                403,
                "origin_rejected",
                o,
            )
            .await;
        }
        expect(
            &c,
            &base.clone().header("Origin", &c.origin),
            403,
            "origin_rejected",
            "repeated origin",
        )
        .await;
        expect(
            &c,
            &base.clone().header("Sec-Fetch-Site", "cross-site"),
            403,
            "origin_rejected",
            "cross-site fetch",
        )
        .await;
        expect(
            &c,
            &base.clone().header("Sec-Fetch-Site", "same-site"),
            403,
            "origin_rejected",
            "same-site fetch",
        )
        .await;
    }
    // The event stream: Origin if sent must match, and one of Origin or
    // Sec-Fetch-Site: same-origin is required.
    let events = RouteName::Events.route();
    let base = build(&c, events, &server.seed).without("Sec-Fetch-Site");
    expect(&c, &base, 403, "origin_rejected", "events without origin").await;
    for o in &bad_origins {
        expect(
            &c,
            &base.clone().header("Origin", o),
            403,
            "origin_rejected",
            o,
        )
        .await;
    }
    for site in ["cross-site", "same-site", "none"] {
        expect(
            &c,
            &base.clone().header("Sec-Fetch-Site", site),
            403,
            "origin_rejected",
            site,
        )
        .await;
    }
    // Other GETs: a cross-site navigation or fetch is refused too.
    for route in ROUTES.iter().filter(|r| {
        r.method == Method::Get && r.auth != RouteAuth::OauthCallback && r.name != RouteName::Events
    }) {
        let base = build(&c, route, &server.seed).without("Sec-Fetch-Site");
        expect(
            &c,
            &base.clone().header("Sec-Fetch-Site", "cross-site"),
            403,
            "origin_rejected",
            "cross-site GET",
        )
        .await;
        expect(
            &c,
            &base.clone().header("Origin", "http://evil.example"),
            403,
            "origin_rejected",
            "foreign origin GET",
        )
        .await;
    }
    server.stop().await;
}

#[tokio::test]
async fn wrong_host_is_rejected_on_every_route() {
    let server = TestServer::with(Options {
        remote_origin: true,
        ..Options::default()
    })
    .await;
    let c = server.signed_in().await;
    let port = server.port;
    let bad_hosts = [
        "evil.example".to_owned(),
        format!("evil.example:{port}"),
        format!("127.0.0.1:{}", port + 1),
        "127.0.0.1".to_owned(),
        format!("localhost.:{port}"),
        format!("127.0.0.1.:{port}"),
        format!("127.1:{port}"),
        format!("2130706433:{port}"),
        format!("0x7f.0.0.1:{port}"),
        format!("[::1]:{port}"),
        format!("user@127.0.0.1:{port}"),
        "mail.example.test.".to_owned(),
        "mail.example.test:8443".to_owned(),
        "www.mail.example.test".to_owned(),
        "attacker.mail-example.test".to_owned(),
        String::new(),
        format!("127.0.0.1:{port}, evil.example"),
    ];
    let mut paths: Vec<Req> = ROUTES.iter().map(|r| build(&c, r, &server.seed)).collect();
    for p in [
        "/healthz",
        "/",
        "/index.html",
        "/assets/whatever.js",
        "/settings",
    ] {
        paths.push(c.req("GET", p));
    }
    for base in &paths {
        for h in &bad_hosts {
            expect(&c, &base.clone().set("Host", h), 403, "forbidden", h).await;
        }
        expect(
            &c,
            &base.clone().without("Host"),
            403,
            "forbidden",
            "no host",
        )
        .await;
        expect(
            &c,
            &base.clone().header("Host", &c.host),
            403,
            "forbidden",
            "two host headers",
        )
        .await;
        // A forwarded host never stands in for the real one.
        expect(
            &c,
            &base
                .clone()
                .set("Host", "evil.example")
                .header("X-Forwarded-Host", &c.host)
                .header("Forwarded", &format!("host={}", c.host)),
            403,
            "forbidden",
            "forwarded host",
        )
        .await;
    }
    server.stop().await;
}

/// Security review I-2: an absolute-form or authority-form request target is
/// refused, even with an allowed `Host`, so no URI authority can disagree
/// with the host name the guard checked.
#[tokio::test]
async fn absolute_form_request_targets_are_rejected() {
    let server = TestServer::with(Options {
        remote_origin: true,
        ..Options::default()
    })
    .await;
    let c = server.signed_in().await;
    let port = server.port;
    let mut targets = Vec::new();
    for path in ["/api/v1/meta", "/healthz", "/", "/settings"] {
        targets.push(format!("http://evil.example{path}"));
        targets.push(format!("http://{}{path}", c.host));
        targets.push(format!("https://127.0.0.1:{port}{path}"));
    }
    for target in &targets {
        expect(&c, &c.req("GET", target), 400, "validation_failed", target).await;
    }
    let enroll = c.req(
        "POST",
        &format!("http://evil.example:{port}/api/v1/auth/enroll"),
    );
    expect(&c, &enroll, 400, "validation_failed", "absolute-form POST").await;
    expect(
        &c,
        &c.req("CONNECT", &format!("evil.example:{port}")),
        400,
        "validation_failed",
        "authority-form",
    )
    .await;
    // The same requests in origin form are served.
    assert_eq!(c.get("/api/v1/meta").await.status, 200);
    assert_eq!(c.get("/healthz").await.status, 200);
    server.stop().await;
}

#[tokio::test]
async fn forwarded_and_proxy_identity_headers_change_nothing() {
    let server = TestServer::with(Options {
        remote_origin: true,
        ..Options::default()
    })
    .await;
    let anon = server.client();
    let forged: &[(&str, &str)] = &[
        ("X-Forwarded-For", "127.0.0.1"),
        ("X-Forwarded-Host", "mail.example.test"),
        ("X-Forwarded-Proto", "https"),
        ("X-Forwarded-Port", "443"),
        (
            "Forwarded",
            "for=127.0.0.1;proto=https;host=mail.example.test",
        ),
        ("X-Real-IP", "127.0.0.1"),
        ("X-Forwarded-User", "owner"),
        ("X-Forwarded-Email", "owner@example.com"),
        ("X-Remote-User", "owner"),
        ("Remote-User", "owner"),
        ("X-Auth-Request-User", "owner"),
        ("X-Authenticated-User", "owner"),
        ("Tailscale-User-Login", "owner@example.com"),
        ("Cf-Access-Authenticated-User-Email", "owner@example.com"),
        ("X-Original-URL", "/api/v1/meta"),
        ("X-Rewrite-URL", "/api/v1/meta"),
        ("X-HTTP-Method-Override", "GET"),
        (
            "Authorization",
            "Bearer AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
        ),
    ];
    for route in session_routes() {
        let mut req = build(&anon, route, &server.seed);
        for (k, v) in forged {
            req = req.header(k, v);
        }
        expect(&anon, &req, 401, "unauthenticated", "forged identity").await;
    }
    // Forwarded HTTPS does not turn the loopback origin into the registered
    // one: no passkeys and no `__Host-` cookie there.
    let mut req = anon.req("GET", "/api/v1/meta");
    for (k, v) in forged {
        req = req.header(k, v);
    }
    let meta = anon.send(&req).await.json();
    assert_eq!(meta["auth"]["passkeysAvailable"], false);
    let code = server.setup_code().await;
    let mut enroll = anon
        .req("POST", "/api/v1/auth/enroll")
        .json(&serde_json::json!({ "code": code, "deviceName": "Laptop" }));
    for (k, v) in forged {
        enroll = enroll.header(k, v);
    }
    let r = anon.send(&enroll).await;
    assert_eq!(r.status, 200, "{}", r.text());
    let cookie = r.header("set-cookie").unwrap();
    assert!(cookie.starts_with("offtray_session="), "{cookie}");
    assert!(!cookie.contains("Secure"));
    server.stop().await;
}

#[tokio::test]
async fn cors_is_never_enabled() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    for route in ROUTES {
        let s = sample(route, &server.seed);
        let preflight = Req::new("OPTIONS", &s.path)
            .header("Host", &c.host)
            .header("Origin", "http://evil.example")
            .header("Access-Control-Request-Method", route.method.as_str())
            .header(
                "Access-Control-Request-Headers",
                "x-csrf-token, content-type",
            );
        let r = c.send(&preflight).await;
        assert!(r.status >= 400, "{} {}", s.path, r.status);
        assert!(
            r.headers
                .iter()
                .all(|(k, _)| !k.to_ascii_lowercase().starts_with("access-control-")),
            "{}: {:?}",
            s.path,
            r.headers
        );
        let mut actual = build(&c, route, &server.seed).set("Origin", "http://evil.example");
        actual = actual.without("Sec-Fetch-Site");
        let r = c.send(&actual).await;
        assert!(
            r.headers
                .iter()
                .all(|(k, _)| !k.to_ascii_lowercase().starts_with("access-control-")),
            "{}",
            s.path
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn oversized_bodies_are_413() {
    let server = TestServer::with(Options {
        mode: offtray_contracts::api::ServerMode::DesktopHost,
        ..Options::default()
    })
    .await;
    let c = server.signed_in().await;
    for route in ROUTES {
        let limit = match body_kind(route.name) {
            BodyKind::None => NO_BODY_LIMIT,
            BodyKind::Json(n) | BodyKind::Raw(n) => n,
        };
        let declared = build(&c, route, &server.seed)
            .body(Vec::new())
            .set("Content-Length", &(limit + 1).to_string());
        expect(&c, &declared, 413, "payload_too_large", "declared length").await;
    }
    // A chunked body without a length is cut off as soon as it exceeds.
    let enroll = c
        .req("POST", "/api/v1/auth/enroll")
        .set("Content-Type", "application/json")
        .header("Transfer-Encoding", "chunked");
    let mut bytes = enroll.bytes();
    let chunk = vec![b'a'; 1024];
    for _ in 0..8 {
        bytes.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        bytes.extend_from_slice(&chunk);
        bytes.extend_from_slice(b"\r\n");
    }
    bytes.extend_from_slice(b"0\r\n\r\n");
    let r = send_raw(server.addr, &bytes).await;
    assert_eq!(r.status, 413, "{}", r.text());
    server.stop().await;
}

#[tokio::test]
async fn json_routes_require_a_json_content_type() {
    let server = TestServer::with(Options {
        mode: offtray_contracts::api::ServerMode::DesktopHost,
        ..Options::default()
    })
    .await;
    let c = server.signed_in().await;
    for route in ROUTES {
        if !matches!(body_kind(route.name), BodyKind::Json(_)) {
            continue;
        }
        let base = build(&c, route, &server.seed);
        for ct in [
            Some("text/plain"),
            Some("application/x-www-form-urlencoded"),
            Some("multipart/form-data; boundary=x"),
            Some("application/jsonx"),
            None,
        ] {
            let req = match ct {
                Some(ct) => base.clone().set("Content-Type", ct),
                None => base.clone().without("Content-Type"),
            };
            expect(
                &c,
                &req,
                400,
                "validation_failed",
                ct.unwrap_or("no content type"),
            )
            .await;
            // Refill the session's budget of the expensive routes.
            server.advance(Duration::from_secs(10));
        }
        // And a JSON body that does not match is a 400 with no echo.
        let canary = "CANARY-echo-7c1d";
        let r = c
            .send(
                &base
                    .clone()
                    .body(format!("{{\"{canary}\": \"{canary}\"}}").into_bytes()),
            )
            .await;
        assert_eq!(r.status, 400, "{}: {}", route.full_path(), r.text());
        assert!(!r.text().contains(canary), "{}", r.text());
    }
    server.stop().await;
}

#[tokio::test]
async fn malformed_ids_are_400() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    for route in ROUTES.iter().filter(|r| r.path_params().next().is_some()) {
        for (name, _) in sample_params(route, &server.seed) {
            let bad = if name == "passkeyId" || name == "authorizationId" {
                "x".repeat(200)
            } else {
                "not%20an%20id".to_owned()
            };
            let path = with_param(route, &server.seed, &name, &bad);
            let mut req = build(&c, route, &server.seed);
            req.target = path;
            let r = c.send(&req).await;
            assert_eq!(r.status, 400, "{} {}: {}", req.method, req.target, r.text());
            assert_eq!(r.code(), "validation_failed");
            assert_eq!(r.json()["error"]["details"][0]["path"], name.as_str());
            assert!(!r.text().contains("not an id"));
        }
    }
    server.stop().await;
}

#[tokio::test]
async fn ids_of_other_accounts_or_unknown_ids_are_404() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let s = &server.seed;
    let unknown = "01JK3V7Q9ZUNKNOWN0000000001";
    let gets = [
        format!(
            "/api/v1/conversations?mailboxId={}&accountId={}",
            s.inbox_b, s.account_a
        ),
        format!("/api/v1/messages/{}/attachments/{}", s.msg_a, s.att_b),
        format!("/api/v1/messages/{}/attachments/{}", s.msg_b, s.att_pdf),
        format!("/api/v1/mailboxes?accountId={unknown}"),
        format!("/api/v1/drafts?accountId={unknown}"),
        format!("/api/v1/search?q=x&accountId={unknown}"),
        format!("/api/v1/recipients?q=x&accountId={unknown}"),
        format!("/api/v1/conversations?view=inbox&accountId={unknown}"),
        format!("/api/v1/conversations/{unknown}"),
        format!("/api/v1/drafts/{unknown}"),
        format!("/api/v1/messages/{unknown}/body"),
        format!("/api/v1/messages/{unknown}/headers"),
        "/api/v1/oauth/authorizations/gone".to_owned(),
    ];
    for path in &gets {
        let r = c.get(path).await;
        assert_eq!(r.status, 404, "{path}: {}", r.text());
        assert_eq!(r.code(), "not_found");
    }
    let r = c
        .post(
            "/api/v1/drafts",
            &serde_json::json!({ "accountId": unknown, "kind": "new" }),
        )
        .await;
    assert_eq!(r.status, 404, "{}", r.text());
    for path in [
        format!("/api/v1/auth/devices/{unknown}"),
        "/api/v1/auth/passkeys/unknown-passkey".to_owned(),
        format!("/api/v1/accounts/{unknown}"),
    ] {
        let r = c.send(&c.req("DELETE", &path)).await;
        assert_eq!(r.status, 404, "{path}: {}", r.text());
    }
    server.stop().await;
}

#[tokio::test]
async fn public_routes_are_rate_limited_per_client() {
    let server = TestServer::with(Options {
        real_limits: true,
        mode: offtray_contracts::api::ServerMode::DesktopHost,
        ..Options::default()
    })
    .await;
    let anon = server.client();
    for route in ROUTES.iter().filter(|r| {
        matches!(
            r.auth,
            RouteAuth::Public | RouteAuth::Bootstrap | RouteAuth::OauthCallback
        )
    }) {
        let req = build(&anon, route, &server.seed);
        let mut limited = None;
        for i in 0..200 {
            let r = anon.send(&req).await;
            if r.status == 429 {
                limited = Some((i, r));
                break;
            }
        }
        let Some((_, r)) = limited else {
            panic!("{} was never rate limited", route.full_path());
        };
        assert_eq!(r.code(), "rate_limited");
        let secs = r.json()["error"]["retryAfterSeconds"].as_u64().unwrap();
        assert!(secs >= 1);
        assert_eq!(r.header("retry-after"), Some(secs.to_string().as_str()));
    }
    server.stop().await;
}

/// Security review F-05: behind a configured trusted proxy, the rate-limit
/// key is the forwarded client address, so one client cannot hold everyone's
/// sign-in in `rate_limited`; without the setting, forwarded headers are
/// ignored and every request through the proxy shares one bucket.
#[tokio::test]
async fn a_trusted_proxy_keys_rate_limits_by_the_forwarded_client() {
    for trusted in [true, false] {
        let server = TestServer::with(Options {
            real_limits: true,
            trusted_proxies: if trusted {
                offtray_security::guards::TrustedProxies::new(["127.0.0.1".parse().unwrap()])
            } else {
                offtray_security::guards::TrustedProxies::none()
            },
            ..Options::default()
        })
        .await;
        let _ = server.setup_code().await;
        let c = server.client();
        let enroll = |ip: &str| {
            c.req("POST", "/api/v1/auth/enroll")
                .header("X-Forwarded-For", ip)
                .json(&serde_json::json!({ "code": "AAAA-BBBB-CCCC-DDDD-EEEE", "deviceName": "x" }))
        };
        let mut last = 0;
        for _ in 0..6 {
            last = c.send(&enroll("192.0.2.1")).await.status;
        }
        assert_eq!(last, 429, "one client is limited");
        let other = c.send(&enroll("192.0.2.2")).await.status;
        if trusted {
            assert_eq!(other, 401, "another client behind the proxy is not");
        } else {
            assert_eq!(other, 429, "untrusted forwarded headers are ignored");
        }
        server.stop().await;
    }
}

/// Security review I-8: behind `trusted_proxies = ["127.0.0.1"]` a local
/// process can claim any client key, but that only splits the limits per
/// claimed client: the global enrolment ceiling still applies.
#[tokio::test]
async fn cycling_forwarded_addresses_still_hits_the_global_limit() {
    let server = TestServer::with(Options {
        real_limits: true,
        trusted_proxies: offtray_security::guards::TrustedProxies::new(["127.0.0.1"
            .parse()
            .unwrap()]),
        ..Options::default()
    })
    .await;
    let _ = server.setup_code().await;
    let c = server.client();
    let mut statuses = Vec::new();
    for i in 0..40 {
        let req = c
            .req("POST", "/api/v1/auth/enroll")
            .header("X-Forwarded-For", &format!("198.51.100.{i}"))
            .json(&serde_json::json!({ "code": "AAAA-BBBB-CCCC-DDDD-EEEE", "deviceName": "x" }));
        statuses.push(c.send(&req).await.status);
    }
    // Every claimed client is new, so only the global bucket (20) can stop it.
    assert!(statuses[..20].iter().all(|s| *s == 401), "{statuses:?}");
    assert!(statuses[20..].iter().all(|s| *s == 429), "{statuses:?}");
    server.stop().await;
}

/// Security review F-11, the reviewer's scenario: while one client floods
/// slow anonymous requests, another client can still read `/meta`, try
/// `/auth/enroll` (answered on its merits, not `429`) and a signed-in device
/// is served. The two clients are told apart by a trusted proxy's
/// forwarding header (the connection-level rules are unit-tested in
/// `http::server`; a reverse proxy must limit connections itself).
#[tokio::test]
async fn one_client_flooding_slow_anonymous_requests_cannot_block_sign_in() {
    use tokio::io::AsyncWriteExt as _;
    let server = TestServer::with(Options {
        trusted_proxies: offtray_security::guards::TrustedProxies::new(["127.0.0.1"
            .parse()
            .unwrap()]),
        ..Options::default()
    })
    .await;
    let owner = server.signed_in().await;
    let mut held = Vec::new();
    for _ in 0..40 {
        let mut s = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        let request_head = format!(
            "POST /api/v1/auth/enroll HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nX-Forwarded-For: 203.0.113.66\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n{{",
            server.port, server.port
        );
        s.write_all(request_head.as_bytes()).await.unwrap();
        held.push(s);
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let other = server.client();
    let meta = other
        .send(
            &other
                .req("GET", "/api/v1/meta")
                .header("X-Forwarded-For", "203.0.113.7"),
        )
        .await;
    assert_eq!(meta.status, 200, "{}", meta.text());
    let enroll = other
        .send(
            &other
                .req("POST", "/api/v1/auth/enroll")
                .header("X-Forwarded-For", "203.0.113.7")
                .json(&serde_json::json!({ "code": "AAAA-BBBB-CCCC", "deviceName": "x" })),
        )
        .await;
    assert_eq!(
        enroll.status,
        401,
        "answered on its merits: {}",
        enroll.text()
    );
    assert_eq!(owner.get("/api/v1/auth/session").await.status, 200);
    // Slow bodies hold no budget slot at all (a slot is taken only once the
    // body has arrived), so even the flooding client's complete requests
    // are served.
    let mine = other
        .send(
            &other
                .req("GET", "/api/v1/meta")
                .header("X-Forwarded-For", "203.0.113.66"),
        )
        .await;
    assert_eq!(mine.status, 200);
    drop(held);
    server.stop().await;
}

/// Security review F-12, the reviewer's reproduction: eight client keys
/// (forged through a trusted loopback proxy) each holding slow public
/// requests while the owner probes `/meta`, with and without a forwarded
/// header, and enrols.
#[tokio::test]
async fn eight_flooding_networks_cannot_block_sign_in() {
    use tokio::io::AsyncWriteExt as _;
    let server = TestServer::with(Options {
        trusted_proxies: offtray_security::guards::TrustedProxies::new(["127.0.0.1"
            .parse()
            .unwrap()]),
        ..Options::default()
    })
    .await;
    let mut held = Vec::new();
    for key in 0..8 {
        for _ in 0..6 {
            let mut s = tokio::net::TcpStream::connect(server.addr).await.unwrap();
            let request_head = format!(
                "GET /api/v1/meta HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nX-Forwarded-For: 198.51.100.{key}\r\nContent-Length: 1000\r\n\r\nx",
                server.port
            );
            s.write_all(request_head.as_bytes()).await.unwrap();
            held.push(s);
        }
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let owner = server.client();
    for _ in 0..10 {
        let r = owner.get("/api/v1/meta").await;
        assert_eq!(r.status, 200, "no forwarded header: {}", r.text());
        let r = owner
            .send(
                &owner
                    .req("GET", "/api/v1/meta")
                    .header("X-Forwarded-For", "203.0.113.7"),
            )
            .await;
        assert_eq!(r.status, 200);
    }
    let code = server.setup_code().await;
    let mut device = server.client();
    assert_eq!(device.enroll(&code, "Owner").await.status, 200);
    drop(held);
    server.stop().await;
}

/// F-12: forwarded IPv6 clients within one /64 are one client for the
/// limits (here: the per-client enrolment rate limit).
#[tokio::test]
async fn forwarded_ipv6_addresses_in_one_slash_64_share_their_limits() {
    let server = TestServer::with(Options {
        real_limits: true,
        trusted_proxies: offtray_security::guards::TrustedProxies::new(["127.0.0.1"
            .parse()
            .unwrap()]),
        ..Options::default()
    })
    .await;
    let _ = server.setup_code().await;
    let c = server.client();
    let enroll = |xff: String| {
        c.req("POST", "/api/v1/auth/enroll")
            .header("X-Forwarded-For", &xff)
            .json(&serde_json::json!({ "code": "AAAA-BBBB-CCCC-DDDD-EEEE", "deviceName": "x" }))
    };
    let mut statuses = Vec::new();
    for i in 0..6 {
        statuses.push(c.send(&enroll(format!("2001:db8:1:2::{i:x}"))).await.status);
    }
    assert_eq!(
        statuses,
        [401, 401, 401, 401, 401, 429],
        "one /64, one bucket"
    );
    // Another /64 has its own; an IPv4-mapped address is its IPv4 address.
    assert_eq!(c.send(&enroll("2001:db8:1:3::1".into())).await.status, 401);
    assert_eq!(c.send(&enroll("192.0.2.44".into())).await.status, 401);
    server.stop().await;
}
