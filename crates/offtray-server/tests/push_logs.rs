//! Web Push never logs an endpoint (a capability URL), a subscription key,
//! the VAPID key or a push body, even at debug level and on failures.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::TestServer;
use common::push::{fast_config, install_fake};
use offtray_contracts::events::ServerEvent;
use offtray_push::testing::{Answer, Subscriber};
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

#[tokio::test]
async fn push_canaries_never_reach_the_logs() {
    let capture = Capture::default();
    init_with(Verbosity::Debug, capture.clone());
    let server = TestServer::start().await;
    let fake = install_fake(&server, fast_config()).await;
    let c = server.signed_in().await;
    let r = c.send(&c.req("POST", "/api/v1/push/key")).await;
    let vapid = r.json()["vapidPublicKey"].as_str().unwrap().to_owned();
    let sub = Subscriber::generate();
    let canary = "CanaryPushPath7f3c";
    let body = json!({
        "endpoint": format!("https://fcm.googleapis.com/fcm/send/{canary}"),
        "keys": { "p256dh": sub.p256dh(), "auth": sub.auth() },
    });
    // A refused endpoint, then the real one.
    let mut bad = body.clone();
    bad["endpoint"] = json!(format!("https://evil.example/{canary}"));
    assert_eq!(c.post("/api/v1/push/subscriptions", &bad).await.status, 400);
    assert_eq!(
        c.post("/api/v1/push/subscriptions", &body).await.status,
        200
    );
    // Delivery with a failure, a test push, then the subscription is gone.
    fake.script(&[Answer::status(503)]);
    server
        .engine
        .events
        .send(ServerEvent::NewMail {
            account_id: server.seed.account_a.clone(),
            count: 1,
        })
        .unwrap();
    for _ in 0..250 {
        if fake.received().len() >= 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(fake.received().len(), 2);
    fake.set_default(Some(Answer::status(410)));
    let r = c.send(&c.req("POST", "/api/v1/push/test")).await;
    assert_eq!(r.json()["results"][0]["outcome"], "removed");
    server.stop().await;

    let logs = String::from_utf8_lossy(&capture.0.lock().unwrap()).into_owned();
    assert!(logs.contains("registered a push subscription"), "{logs}");
    assert!(logs.contains("removed a push subscription"), "{logs}");
    for secret in [
        canary,
        "fcm/send",
        "evil.example",
        &sub.p256dh(),
        &sub.auth(),
        &vapid,
        "new_mail\"",
    ] {
        assert!(!logs.contains(secret), "{secret} leaked into the logs");
    }
}
