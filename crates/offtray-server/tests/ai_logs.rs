//! What a local AI request leaves in the server log at the default
//! verbosity: one `ai request done` or `ai request failed` line with the
//! task, an outcome code and the duration, and never mail or model output
//! (docs/features/local-ai.md, "Verifying with a real model", step 5).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use common::TestServer;
use offtray_ai::fake::{FakeOllama, FakeResponse};
use offtray_server::logging::{Verbosity, init_with};
use serde_json::json;
use tracing_subscriber::fmt::MakeWriter;

const MODEL: &str = "synthetic-model:8b";
const SUMMARY: &str = "CANARY-model-summary of the synthetic conversation";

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
        // The default verbosity of `offtray-server run`.
        init_with(Verbosity::Normal, c.clone());
        c
    })
}

fn logs() -> String {
    String::from_utf8_lossy(&capture().0.lock().unwrap()).into_owned()
}

#[tokio::test]
async fn ai_outcomes_reach_the_log_without_content() {
    let _ = capture();
    let server = TestServer::start().await;
    let c = server.signed_in().await;
    let fake = FakeOllama::start().await;
    let r = c
        .send(
            &c.req("PUT", "/api/v1/ai/settings")
                .json(&json!({ "enabled": true, "endpoint": fake.endpoint(), "model": MODEL })),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());
    let conversation = server.seed.conv_a.to_string();

    fake.push(FakeResponse::Chat(
        json!({ "summary": SUMMARY }).to_string(),
    ));
    let r = c
        .post(
            "/api/v1/ai/tasks",
            &json!({ "taskId": "op_7f3c9a1e-5b2d-4c8e-9f10-000000000001", "task": "summarize", "conversationId": conversation }),
        )
        .await;
    assert_eq!(r.status, 200, "{}", r.text());

    fake.push(FakeResponse::Raw("not json".into()));
    let r = c
        .post(
            "/api/v1/ai/tasks",
            &json!({ "taskId": "op_7f3c9a1e-5b2d-4c8e-9f10-000000000002", "task": "action_items", "conversationId": conversation }),
        )
        .await;
    assert_ne!(r.status, 200, "{}", r.text());
    server.stop().await;

    let logs = logs();
    let done: Vec<&str> = logs
        .lines()
        .filter(|l| l.contains("ai request done"))
        .collect();
    assert_eq!(done.len(), 1, "{logs}");
    assert!(done[0].contains("offtray_ai"), "{}", done[0]);
    assert!(done[0].contains("task=\"summarize\""), "{}", done[0]);
    assert!(done[0].contains(" ms="), "{}", done[0]);
    let failed: Vec<&str> = logs
        .lines()
        .filter(|l| l.contains("ai request failed"))
        .collect();
    assert_eq!(failed.len(), 1, "{logs}");
    assert!(failed[0].contains("task=\"action_items\""), "{}", failed[0]);
    assert!(failed[0].contains("outcome="), "{}", failed[0]);
    // Neither the model's answer nor the conversation is logged.
    assert!(!logs.contains("CANARY"), "{logs}");
    assert!(!logs.contains(&conversation), "{logs}");
}
