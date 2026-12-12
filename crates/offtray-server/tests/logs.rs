//! No secret, cookie value, code, address, subject, filename or query
//! value appears in the logs, even at debug level.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use common::{BOOTSTRAP, Options, TestServer};
use offtray_contracts::api::ServerMode;
use offtray_server::logging::{Verbosity, init_with};
use serde_json::json;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = Self;
    fn make_writer(&'a self) -> Self {
        self.clone()
    }
}

fn capture() -> &'static Capture {
    static C: OnceLock<Capture> = OnceLock::new();
    C.get_or_init(|| {
        let c = Capture::default();
        init_with(Verbosity::Debug, c.clone());
        c
    })
}

fn logs() -> String {
    String::from_utf8_lossy(&capture().0.lock().unwrap()).into_owned()
}

#[tokio::test]
async fn canaries_never_reach_the_logs() {
    let _ = capture();
    let server = TestServer::with(Options {
        mode: ServerMode::DesktopHost,
        ..Options::default()
    })
    .await;
    let mut secrets: Vec<String> = vec![BOOTSTRAP.to_owned()];

    // Bootstrap exchange: cookie and CSRF token.
    let mut app = server.client();
    let r = app
        .post(
            "/api/v1/auth/desktop/exchange",
            &json!({ "bootstrapSecret": BOOTSTRAP, "deviceName": "CANARY-device-name" }),
        )
        .await;
    assert_eq!(r.status, 200);
    app.adopt(&r);
    secrets.push(
        app.cookie
            .clone()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_owned(),
    );
    secrets.push(app.csrf.clone().unwrap());

    // A wrong bootstrap attempt with a canary value.
    let wrong = "CANARY-wrong-bootstrap-secret-0123456789abcdefghij";
    let _ = server
        .client()
        .post(
            "/api/v1/auth/desktop/exchange",
            &json!({ "bootstrapSecret": wrong, "deviceName": "x" }),
        )
        .await;
    secrets.push(wrong.to_owned());

    // Pairing code, used; a wrong code.
    let pairing = app
        .send(&app.req("POST", "/api/v1/auth/pairing-codes"))
        .await
        .json();
    let code = pairing["code"].as_str().unwrap().to_owned();
    let mut browser = server.client();
    let _ = browser.enroll("CANARYCODE01", "x").await;
    assert_eq!(browser.enroll(&code, "Browser").await.status, 200);
    secrets.push(code.clone());
    secrets.push(code.replace('-', ""));
    secrets.push(
        browser
            .cookie
            .clone()
            .unwrap()
            .split_once('=')
            .unwrap()
            .1
            .to_owned(),
    );

    // Recovery codes.
    let rec = app
        .send(&app.req("POST", "/api/v1/auth/recovery-codes"))
        .await
        .json();
    for c in rec["codes"].as_array().unwrap() {
        secrets.push(c.as_str().unwrap().to_owned());
    }
    let _ = server
        .client()
        .post(
            "/api/v1/auth/recovery",
            &json!({ "code": rec["codes"][0], "deviceName": "Recovered" }),
        )
        .await;

    // Credentials and OAuth material in bodies and queries.
    let password = "CANARY-app-password";
    let _ = app
        .post(
            "/api/v1/accounts/test",
            &json!({
                "imap": { "host": "mail.example.test", "port": 993, "security": "tls" },
                "smtp": { "host": "mail.example.test", "port": 465, "security": "tls" },
                "auth": { "type": "password", "username": "CANARY-user@example.com", "password": password },
            }),
        )
        .await;
    // Re-authorising an account: a new password and SMTP user name.
    let r = app
        .post(
            &format!("/api/v1/accounts/{}/reauthorize", server.seed.account_a),
            &json!({
                "provider": "imap-smtp",
                "password": "CANARY-reauth-password",
                "smtpUsername": "CANARY-smtp-user@example.com",
            }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    assert!(!r.text().contains("CANARY"), "{}", r.text());
    let _ = app
        .post(
            "/api/v1/oauth/authorizations",
            &json!({ "provider": "gmail", "clientId": "CANARY-client-id", "clientSecret": "CANARY-client-secret" }),
        )
        .await;
    let _ = app
        .get("/api/v1/oauth/callback?state=CANARY-state&code=CANARY-oauth-code")
        .await;
    let _ = app.get("/api/v1/search?q=CANARY-search-text").await;
    let _ = app.get("/api/v1/recipients?q=CANARY-recipient").await;
    // A filename in an upload and in a malformed path.
    let _ = app
        .send(
            &app.req(
                "POST",
                &format!("/api/v1/drafts/{}/attachments", server.seed.draft_a),
            )
            .header("X-Filename", "CANARY-filename.txt")
            .body(b"x".to_vec()),
        )
        .await;
    let _ = app.get("/api/v1/conversations/CANARY-path-segment").await;
    let _ = app.get("/CANARY-static-path").await;
    // Bad requests: wrong Host, Origin and CSRF with canary values.
    let _ = app
        .send(
            &app.req("GET", "/api/v1/meta")
                .set("Host", "canary-host.example"),
        )
        .await;
    let _ = app
        .send(
            &app.req("POST", "/api/v1/auth/logout")
                .set("Origin", "http://canary-origin.example"),
        )
        .await;
    let _ = app
        .send(
            &app.req("POST", "/api/v1/auth/logout")
                .set("X-CSRF-Token", "CANARY-csrf"),
        )
        .await;
    let mut tossed = app.clone();
    tossed.cookie = Some("offtray_session=CANARYCOOKIEVALUE0123456789abcdefghijklmnopq".into());
    let _ = tossed.get("/api/v1/auth/session").await;
    // Logout last.
    let _ = app.send(&app.req("POST", "/api/v1/auth/logout")).await;
    server.stop().await;

    let text = logs();
    assert!(
        text.contains("route=\"/auth/desktop/exchange\""),
        "request lines are logged:\n{text}"
    );
    let lower = text.to_lowercase();
    assert!(
        !lower.contains("canary"),
        "a canary leaked into the logs:\n{text}"
    );
    for s in &secrets {
        assert!(
            !text.contains(s.as_str()),
            "secret leaked into the logs:\n{text}"
        );
    }
    assert!(!text.contains("example.com"), "an address leaked:\n{text}");
}
