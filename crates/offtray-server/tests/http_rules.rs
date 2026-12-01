//! Attachment headers, uploads, static assets and the SPA fallback,
//! security headers on every response class, `/healthz`, the OAuth
//! callback page, the draft conflict and the event stream's fan-out.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::time::Duration;

use common::http::Req;
use common::{Options, TestServer};
use offtray_contracts::events::{ChangeScope, ServerEvent};
use offtray_server::state::WebRoot;
use serde_json::json;

const APP_CSP: &str = offtray_server::http::headers::APP_CSP;

#[tokio::test]
async fn attachment_headers() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let s = &server.seed;
    let url = |att: &offtray_contracts::AttachmentId, inline: bool| {
        format!(
            "/api/v1/messages/{}/attachments/{att}{}",
            s.msg_a,
            if inline { "?inline=true" } else { "" }
        )
    };
    // Download (default): octet-stream, attachment, nosniff, sandbox CSP.
    for att in [&s.att_pdf, &s.att_png, &s.att_svg, &s.att_html, &s.att_exe] {
        let r = c.get(&url(att, false)).await;
        assert_eq!(r.status, 200, "{}", r.text());
        assert_eq!(r.header("content-type"), Some("application/octet-stream"));
        assert!(
            r.header("content-disposition")
                .unwrap()
                .starts_with("attachment; filename=\"")
        );
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(r.header("cache-control"), Some("no-store"));
        assert_eq!(
            r.header("cross-origin-resource-policy"),
            Some("same-origin")
        );
    }
    // Inline only for inert previews, with the exact type and a sandbox.
    for (att, ty) in [
        (&s.att_pdf, "application/pdf"),
        (&s.att_png, "image/png"),
        (&s.att_html, "text/plain; charset=utf-8"),
    ] {
        let r = c.get(&url(att, true)).await;
        assert_eq!(r.header("content-type"), Some(ty));
        assert!(
            r.header("content-disposition")
                .unwrap()
                .starts_with("inline; ")
        );
        assert_eq!(
            r.header("content-security-policy"),
            Some("sandbox; default-src 'none'")
        );
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(
            r.header("cross-origin-resource-policy"),
            Some("same-origin")
        );
    }
    // Never SVG or HTML inline, never an executable.
    for att in [&s.att_svg, &s.att_exe] {
        let r = c.get(&url(att, true)).await;
        assert_eq!(r.header("content-type"), Some("application/octet-stream"));
        assert!(
            r.header("content-disposition")
                .unwrap()
                .starts_with("attachment;")
        );
    }
    let r = c.get(&url(&s.att_html, true)).await;
    assert!(!r.header("content-type").unwrap().contains("html"));
    // Unknown query parameters are refused.
    let r = c
        .get(&format!(
            "{}?inline=true&download=1",
            url(&s.att_pdf, false)
        ))
        .await;
    assert_eq!(r.status, 400);
    server.stop().await;
}

#[tokio::test]
async fn hostile_attachment_filenames_never_reach_headers_raw() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let seed = server.seed.clone();
    let names = [
        "a\"b.pdf",
        "evil\r\nSet-Cookie: pwned=1.pdf",
        "../../../etc/passwd",
        "C:\\Windows\\evil.exe",
        "r\u{e9}sum\u{e9} \u{20ac}.pdf",
        "\u{202e}fdp.exe",
        "%0d%0aX-Injected: 1.txt",
        "; filename=override.html",
        "",
    ];
    for name in names {
        let (msg, filename) = (seed.msg_a.clone(), name.to_owned());
        let att = server
            .store
            .transaction(move |tx| {
                tx.messages().set_attachments(
                    &msg,
                    &[offtray_storage::repos::messages::AttachmentInput {
                        filename,
                        mime_type: "application/pdf".into(),
                        size_bytes: 1,
                        inline: false,
                        content_id: None,
                        part_ref: "2".into(),
                        preview: offtray_contracts::domain::AttachmentPreview::Pdf,
                        blob_id: None,
                    }],
                    None,
                )
            })
            .await;
        let Ok(att) = att else { continue }; // storage may refuse some names itself
        let r = c
            .get(&format!(
                "/api/v1/messages/{}/attachments/{}",
                seed.msg_a, att[0].id
            ))
            .await;
        assert_eq!(r.status, 200);
        let cd = r.header("content-disposition").unwrap();
        assert!(cd.is_ascii(), "{cd}");
        assert!(!cd.contains('\r') && !cd.contains('\n'), "{cd}");
        assert!(r.header("set-cookie").is_none());
        assert!(r.header("x-injected").is_none());
        assert!(!cd.contains('/') && !cd.contains('\\'), "{cd}");
        let (head, _) = cd.split_once("; filename*=").unwrap();
        // The quoted fallback has exactly two quotes.
        assert_eq!(head.matches('"').count(), 2, "{cd}");
    }
    server.stop().await;
}

#[tokio::test]
async fn draft_attachment_upload() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let path = format!("/api/v1/drafts/{}/attachments", server.seed.draft_a);
    let upload = |name: Option<&str>, body: Vec<u8>| {
        let mut r = c
            .req("POST", &path)
            .set("Content-Type", "text/plain")
            .body(body);
        if let Some(n) = name {
            r = r.header("X-Filename", n);
        }
        r
    };
    let r = c
        .send(&upload(
            Some("r%C3%A9sum%C3%A9%20v2.txt"),
            b"hello".to_vec(),
        ))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(server.engine.was_called("add_draft_attachment"));
    for (name, why) in [
        (None, "missing"),
        (Some("%ZZ"), "bad escape"),
        (Some("%FF%FE"), "not UTF-8"),
        (Some("a%0Ab.txt"), "control character"),
        (Some("%20"), "blank"),
        (Some(".."), "dot-dot"),
    ] {
        let r = c.send(&upload(name, b"x".to_vec())).await;
        assert_eq!(r.status, 400, "{why}: {}", r.text());
        assert_eq!(r.json()["error"]["details"][0]["path"], "X-Filename");
    }
    let r = c.send(&upload(Some("empty.txt"), Vec::new())).await;
    assert_eq!(r.status, 400);
    // Over the cap: refused from the declared length, before reading.
    let big = c.req("POST", &path).header("X-Filename", "big.bin").set(
        "Content-Length",
        &(offtray_server::http::dispatch::MAX_UPLOAD_BYTES + 1).to_string(),
    );
    assert_eq!(c.send(&big).await.status, 413);
    server.stop().await;
}

#[tokio::test]
async fn draft_conflict_leaks_nothing() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let content: serde_json::Value = serde_json::to_value(common::engine::example::<
        offtray_contracts::domain::DraftContent,
    >("DraftContent", 0))
    .unwrap();
    let r = c
        .send(
            &c.req("PUT", &format!("/api/v1/drafts/{}", server.seed.draft_a))
                .json(&json!({ "expectedRevision": 999, "content": content })),
        )
        .await;
    assert_eq!(r.status, 409, "{}", r.text());
    assert_eq!(r.code(), "conflict");
    assert!(!r.text().contains(common::engine::CONFLICT_CANARY));
    server.stop().await;
}

#[tokio::test]
async fn embedded_web_ui_and_spa_fallback() {
    let server = TestServer::start().await;
    let c = server.client();
    let index = c.get("/").await;
    assert_eq!(index.status, 200);
    assert_eq!(
        index.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.header("cache-control"), Some("no-store"));
    assert_eq!(index.header("content-security-policy"), Some(APP_CSP));
    if offtray_server::meta::web_ui_bundled() {
        // A hashed asset referenced by index.html: immutable, correct type.
        let text = index.text();
        let asset = text
            .split("src=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .unwrap();
        let r = c.get(asset).await;
        assert_eq!(r.status, 200, "{asset}");
        assert_eq!(
            r.header("content-type"),
            Some("text/javascript; charset=utf-8")
        );
        assert_eq!(
            r.header("cache-control"),
            Some("public, max-age=31536000, immutable")
        );
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    } else {
        assert!(index.text().contains("does not include the web interface"));
    }
    // Navigations fall back to index.html; missing assets do not.
    for nav in ["/settings", "/conversations/abc", "/inbox?view=unread"] {
        let r = c.get(nav).await;
        assert_eq!(r.status, 200, "{nav}");
        assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
    }
    let r = c
        .send(
            &c.req("GET", "/assets/missing-abc.js")
                .header("Accept", "*/*"),
        )
        .await;
    assert_eq!(r.status, 404);
    let r = c.send(&c.req("GET", "/settings.json")).await;
    assert_eq!(r.status, 404);
    // Traversal and odd paths never escape.
    for p in [
        "/../Cargo.toml",
        "/assets/../../Cargo.toml",
        "/%2e%2e/Cargo.toml",
        "/.env",
        "/assets/%2e%2e%2fsecret",
        "/a\\..\\b",
    ] {
        let r = c.get(p).await;
        assert!(r.status == 404 || r.status == 400, "{p}: {}", r.status);
        assert!(!r.text().contains("[package]"));
    }
    // Only GET and HEAD.
    let r = c.send(&c.req("POST", "/")).await;
    assert_eq!(r.status, 405);
    let r = c.send(&c.req("HEAD", "/")).await;
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len(), 0);
    server.stop().await;
}

#[tokio::test]
async fn web_root_directory_cannot_be_escaped() {
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("secret.txt"), "CANARY-outside-root").unwrap();
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("index.html"),
        "<!doctype html><title>dev</title>",
    )
    .unwrap();
    std::fs::create_dir(root.path().join("assets")).unwrap();
    std::fs::write(root.path().join("assets/app-1.js"), "console.log(1)").unwrap();
    std::os::unix::fs::symlink(
        outside.path().join("secret.txt"),
        root.path().join("assets/link.js"),
    )
    .unwrap();
    std::fs::write(root.path().join(".hidden"), "CANARY-hidden").unwrap();
    let server = TestServer::with(Options {
        web_root: WebRoot::Dir(root.path().to_path_buf()),
        ..Options::default()
    })
    .await;
    let c = server.client();
    assert!(c.get("/").await.text().contains("dev"));
    assert_eq!(c.get("/assets/app-1.js").await.text(), "console.log(1)");
    for p in [
        "/assets/link.js",
        "/.hidden",
        "/../secret.txt",
        "/assets/../../secret.txt",
    ] {
        let r = c.send(&c.req("GET", p).header("Accept", "*/*")).await;
        assert!(!r.text().contains("CANARY"), "{p}");
    }
    server.stop().await;
}

#[tokio::test]
async fn security_headers_on_every_response_class() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let anon = server.client();
    let responses = vec![
        ("api ok", c.get("/api/v1/auth/session").await),
        ("api error", anon.get("/api/v1/auth/session").await),
        ("api 404", c.get("/api/v1/nope").await),
        ("healthz", c.get("/healthz").await),
        ("meta", anon.get("/api/v1/meta").await),
        ("index", anon.get("/").await),
        ("spa", anon.get("/settings").await),
        (
            "static 404",
            anon.send(&anon.req("GET", "/x.js").header("Accept", "*/*"))
                .await,
        ),
        (
            "host rejected",
            anon.send(&anon.req("GET", "/").set("Host", "evil.example"))
                .await,
        ),
        (
            "oauth callback",
            anon.get("/api/v1/oauth/callback?state=x").await,
        ),
        (
            "attachment",
            c.get(&format!(
                "/api/v1/messages/{}/attachments/{}",
                server.seed.msg_a, server.seed.att_pdf
            ))
            .await,
        ),
    ];
    for (what, r) in &responses {
        assert_eq!(
            r.header("x-content-type-options"),
            Some("nosniff"),
            "{what}"
        );
        assert_eq!(r.header("referrer-policy"), Some("no-referrer"), "{what}");
        assert_eq!(r.header("x-frame-options"), Some("DENY"), "{what}");
        assert_eq!(
            r.header("cross-origin-opener-policy"),
            Some("same-origin"),
            "{what}"
        );
        assert_eq!(
            r.header("cross-origin-resource-policy"),
            Some("same-origin"),
            "{what}"
        );
        let pp = r.header("permissions-policy").unwrap();
        assert!(pp.contains("publickey-credentials-get=(self)"), "{what}");
        assert!(pp.contains("publickey-credentials-create=(self)"), "{what}");
        assert!(pp.contains("camera=()"), "{what}");
        assert!(r.header("content-security-policy").is_some(), "{what}");
        assert!(r.header("server").is_none(), "{what}: no fingerprint");
        assert!(r.header("x-powered-by").is_none(), "{what}");
        assert!(
            r.header("strict-transport-security").is_none(),
            "{what}: loopback is HTTP"
        );
        assert!(
            r.headers
                .iter()
                .all(|(k, _)| !k.to_ascii_lowercase().starts_with("access-control-")),
            "{what}"
        );
    }
    for (what, r) in &responses[..5] {
        assert_eq!(r.header("cache-control"), Some("no-store"), "{what}");
        assert!(
            r.header("content-security-policy")
                .unwrap()
                .starts_with("default-src 'none'"),
            "{what}"
        );
    }
    for (what, r) in &responses[5..7] {
        let csp = r.header("content-security-policy").unwrap();
        assert_eq!(csp, APP_CSP, "{what}");
        for must in [
            "script-src 'self'",
            "frame-ancestors 'none'",
            "object-src 'none'",
            "base-uri 'none'",
            "connect-src 'self'",
        ] {
            assert!(csp.contains(must), "{what}: {must}");
        }
        assert!(!csp.contains("unsafe-eval"));
        assert!(
            !csp.split(';')
                .any(|d| d.trim().starts_with("script-src") && d.contains("unsafe-inline"))
        );
    }
    server.stop().await;
}

#[tokio::test]
async fn healthz_reveals_nothing() {
    let server = TestServer::start().await;
    let c = server.client();
    let r = c.get("/healthz").await;
    assert_eq!(r.status, 200);
    assert_eq!(r.text(), r#"{"status":"ok"}"#);
    let names: Vec<String> = r
        .headers
        .iter()
        .map(|(k, _)| k.to_ascii_lowercase())
        .collect();
    for n in &names {
        assert!(
            [
                "content-type",
                "content-length",
                "date",
                "connection",
                "x-content-type-options",
                "referrer-policy",
                "x-frame-options",
                "cross-origin-opener-policy",
                "cross-origin-resource-policy",
                "permissions-policy",
                "cache-control",
                "content-security-policy",
            ]
            .contains(&n.as_str()),
            "unexpected header {n}"
        );
    }
    // Host-checked; only GET.
    assert_eq!(
        c.send(&c.req("GET", "/healthz").set("Host", "evil.example"))
            .await
            .status,
        403
    );
    assert_eq!(c.send(&c.req("POST", "/healthz")).await.status, 404);
    server.stop().await;
}

#[tokio::test]
async fn oauth_callback_page() {
    let server = TestServer::start().await;
    let c = server.client();
    // A cross-site navigation from the provider is fine for this route.
    let ok = c
        .send(
            &c.req(
                "GET",
                "/api/v1/oauth/callback?state=good-state&code=synthetic-code&scope=email%20openid&authuser=0",
            )
            .header("Sec-Fetch-Site", "cross-site"),
        )
        .await;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.header("content-type"), Some("text/html; charset=utf-8"));
    assert!(ok.text().contains("Account connected"));
    let csp = ok.header("content-security-policy").unwrap();
    assert!(csp.starts_with("default-src 'none'"));
    assert!(!csp.contains("script-src"));
    assert!(!ok.text().contains("<script"));
    let completed = server.engine.oauth_completed.lock().unwrap().clone();
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].code.as_deref(), Some("synthetic-code"));
    // No reflection of anything in the request.
    for q in [
        "state=bad&code=%3Cscript%3Ealert(1)%3C%2Fscript%3E",
        "error=%3Cimg%20src%3Dx%3E",
        "state=a&state=b&code=c",
        "",
    ] {
        let r = c.get(&format!("/api/v1/oauth/callback?{q}")).await;
        assert_eq!(r.status, 200);
        assert!(r.text().contains("did not complete"));
        assert!(!r.text().contains("alert") && !r.text().contains("<img"));
    }
    // getOAuthAuthorization is a 404 once gone.
    let s = server.signed_in().await;
    assert_eq!(s.get("/api/v1/oauth/authorizations/gone").await.status, 404);
    server.stop().await;
}

#[tokio::test]
async fn event_stream_fan_out_and_lag() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let mut stream = c.events().await;
    assert_eq!(
        stream.next_event(Duration::from_secs(5)).await.unwrap()["type"],
        "hello"
    );
    // Server events (another device changed preferences) reach the stream.
    let r = c
        .send(
            &c.req("PATCH", "/api/v1/preferences")
                .json(&json!({ "theme": "dark" })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let ev = stream.next_event(Duration::from_secs(5)).await.unwrap();
    assert_eq!(ev["type"], "changed");
    assert_eq!(ev["scope"], "preferences");
    // A burst beyond the channel capacity becomes "refetch" events.
    for _ in 0..200 {
        let _ = server.engine.events.send(ServerEvent::Changed {
            scope: ChangeScope::Conversations,
            account_id: None,
            conversation_ids: None,
        });
    }
    let mut scopes = std::collections::BTreeSet::new();
    while let Some(ev) = stream.next_event(Duration::from_millis(500)).await {
        assert_eq!(ev["type"], "changed");
        scopes.insert(ev["scope"].as_str().unwrap().to_owned());
    }
    for s in [
        "accounts",
        "mailboxes",
        "conversations",
        "drafts",
        "outbox",
        "preferences",
    ] {
        assert!(scopes.contains(s), "{s} in {scopes:?}");
    }
    server.stop().await;
}

#[tokio::test]
async fn unknown_api_paths_are_json_404_and_requests_have_ids() {
    let server = TestServer::start().await;
    let c = server.client();
    for p in ["/api/v1/nope", "/api/v2/meta", "/api", "/api/v1/meta/"] {
        let r = c.get(p).await;
        assert_eq!(r.status, 404, "{p}");
        assert_eq!(r.code(), "not_found");
        assert!(r.json()["error"]["requestId"].as_str().unwrap().len() >= 16);
    }
    let r = Req::new("DELETE", "/api/v1/meta").header("Host", &c.host);
    let r = c.send(&r.header("Origin", &c.origin)).await;
    assert_eq!(r.status, 404);
    assert_eq!(r.code(), "not_found");
    server.stop().await;
}

/* ------------------------------------------- connection exhaustion (F-03) */

fn small_listener() -> Options {
    Options {
        serve: offtray_server::http::server::ServeOptions {
            max_connections: 8,
            max_connections_per_client: 6,
            header_read_timeout: Duration::from_secs(2),
            ..offtray_server::http::server::ServeOptions::default()
        },
        ..Options::default()
    }
}

/// Security review F-03: idle connections and slow request bodies held by
/// an anonymous client never lock out new clients, signed in or not: the
/// oldest unauthenticated connection is closed to make room.
#[tokio::test]
async fn slow_and_idle_connections_never_lock_out_new_clients() {
    use tokio::io::AsyncWriteExt as _;
    let server = TestServer::with(small_listener()).await;
    let owner = server.signed_in().await;
    let mut held = Vec::new();
    for i in 0..12 {
        let mut s = tokio::net::TcpStream::connect(server.addr).await.unwrap();
        if i % 2 == 0 {
            // Complete headers, then a body that trickles.
            let request_head = format!(
                "POST /api/v1/auth/enroll HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: 1000\r\n\r\n{{",
                server.port, server.port
            );
            s.write_all(request_head.as_bytes()).await.unwrap();
        }
        held.push(s);
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    for _ in 0..3 {
        let r = owner.get("/api/v1/auth/session").await;
        assert_eq!(r.status, 200, "the owner is served");
        let r = server.client().get("/api/v1/meta").await;
        assert_eq!(r.status, 200, "a new anonymous client is served");
    }
    drop(held);
    server.stop().await;
}

/// An idle keep-alive connection is closed after the header timeout, and
/// a request body that arrives too slowly is cut off.
#[tokio::test]
async fn idle_connections_close_and_slow_bodies_time_out() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let server = TestServer::with(small_listener()).await;
    // Idle: nothing sent at all.
    let mut idle = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let mut buf = [0u8; 64];
    // Closed by the server (EOF or reset) well before this timeout.
    let closed = tokio::time::timeout(Duration::from_secs(5), idle.read(&mut buf)).await;
    assert!(closed.is_ok(), "an idle connection is closed");
    // Idle between keep-alive requests.
    let mut ka = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let req = format!(
        "GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
        server.port
    );
    ka.write_all(req.as_bytes()).await.unwrap();
    let mut got = Vec::new();
    let closed = tokio::time::timeout(Duration::from_secs(6), ka.read_to_end(&mut got)).await;
    assert!(
        closed.is_ok(),
        "the keep-alive connection was closed when idle"
    );
    assert!(String::from_utf8_lossy(&got).starts_with("HTTP/1.1 200"));
    // Slow body: one byte, then nothing; the total read deadline answers.
    let mut slow = tokio::net::TcpStream::connect(server.addr).await.unwrap();
    let head = format!(
        "POST /api/v1/auth/enroll HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: 100\r\nConnection: close\r\n\r\n{{",
        server.port, server.port
    );
    slow.write_all(head.as_bytes()).await.unwrap();
    let mut out = Vec::new();
    let r = tokio::time::timeout(Duration::from_secs(25), slow.read_to_end(&mut out)).await;
    assert!(r.is_ok(), "the slow body was cut off");
    let text = String::from_utf8_lossy(&out);
    assert!(
        text.is_empty() || text.starts_with("HTTP/1.1 400"),
        "{text}"
    );
    server.stop().await;
}

/// The message source (offered for messages too expensive to display) is
/// a download only, with the attachment headers.
#[tokio::test]
async fn the_message_source_is_a_download_never_inline() {
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let r = c
        .get(&format!("/api/v1/messages/{}/source", server.seed.msg_a))
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert_eq!(r.header("content-type"), Some("application/octet-stream"));
    assert!(
        r.header("content-disposition")
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
    assert!(
        r.header("content-security-policy")
            .unwrap()
            .contains("sandbox")
    );
    let r = c.get("/api/v1/messages/nonexistent/source").await;
    assert_eq!(r.status, 404);
    server.stop().await;
}
