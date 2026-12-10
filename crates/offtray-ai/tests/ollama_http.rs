//! The real client against a fake Ollama server bound to loopback in the
//! test: wire shapes, redirects, size caps, timeouts, cancellation and the
//! "only the configured endpoint" rule, measured by counting connections.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Arc;
use std::time::Duration;

use offtray_ai::fake::{FakeOllama, FakeResponse};
use offtray_ai::{
    AiError, AiService, Backend, ClientConfig, ConversationInput, LoopbackEndpoint, MailMessage,
    OllamaClient, TaskInput,
};
use offtray_contracts::ai::{AiSettings, AiTask, AiTaskResult};
use offtray_contracts::provider::CancellationToken;
use serde_json::json;

fn client() -> OllamaClient {
    OllamaClient::new(ClientConfig {
        connect_timeout: Duration::from_secs(2),
        list_timeout: Duration::from_secs(2),
        chat_timeout: Duration::from_millis(800),
        ..ClientConfig::default()
    })
}

fn service() -> AiService {
    AiService::new(Arc::new(client()), Arc::new(|| "nonce42".to_owned()), 2)
}

fn settings(fake: &FakeOllama) -> AiSettings {
    AiSettings {
        enabled: true,
        endpoint: fake.endpoint(),
        model: Some("synthetic-model:8b".into()),
    }
}

fn input(task: AiTask) -> TaskInput {
    TaskInput {
        task,
        conversation: ConversationInput {
            subject: "Venue".into(),
            messages: vec![MailMessage {
                from: "Alice Example <alice@example.com>".into(),
                date: None,
                subject: "Venue".into(),
                body: "Can you send the floor plan by Friday?".into(),
            }],
            earlier_omitted: 0,
        },
        labels: vec![],
        applied: vec![],
        folders: vec![],
        current_folder: None,
    }
}

#[tokio::test]
async fn lists_models_and_ignores_malformed_entries() {
    let fake = FakeOllama::start().await;
    fake.set_models(json!([
        { "name": "synthetic-model:8b", "model": "synthetic-model:8b", "size": 4_920_753_328u64,
          "digest": "0", "details": { "family": "synthetic", "parameter_size": "8B\u{202e}" } },
        { "name": "<script>alert(1)</script>", "size": 1 },
        { "model": "other-model:latest" },
        { "size": 3 },
    ]));
    let models = service()
        .list_models(&settings(&fake), &CancellationToken::new())
        .await
        .unwrap();
    let names: Vec<&str> = models.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(names, ["other-model:latest", "synthetic-model:8b"]);
    assert_eq!(models[1].parameter_size.as_deref(), Some("8B"));
    assert_eq!(models[1].size_bytes, Some(4_920_753_328));
    let req = &fake.requests()[0];
    assert_eq!(
        (req.method.as_str(), req.path.as_str()),
        ("GET", "/api/tags")
    );
    assert_eq!(
        req.host.as_deref(),
        Some(&*format!("127.0.0.1:{}", fake.addr().port()))
    );
    assert_eq!(req.origin, None);
}

#[tokio::test]
async fn chat_request_is_structured_short_lived_and_tool_free() {
    let fake = FakeOllama::start().await;
    fake.push(FakeResponse::Chat(
        r#"{"summary":"Alice wants the floor plan by Friday."}"#.into(),
    ));
    let r = service()
        .run(
            &settings(&fake),
            "t1",
            input(AiTask::Summarize),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        matches!(r, AiTaskResult::Summarize { ref summary, .. } if summary.contains("floor plan"))
    );
    let reqs = fake.requests();
    assert_eq!(reqs.len(), 1);
    let body = &reqs[0].body;
    assert_eq!(reqs[0].path, "/api/chat");
    assert_eq!(body["model"], "synthetic-model:8b");
    assert_eq!(body["stream"], false);
    assert_eq!(body["keep_alive"], "60s");
    assert_eq!(body["format"]["type"], "object");
    assert!(body.get("tools").is_none(), "no tools are ever offered");
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[1]["role"], "user");
    assert!(
        !messages[0]["content"]
            .as_str()
            .unwrap()
            .contains("floor plan")
    );
    assert!(
        messages[1]["content"]
            .as_str()
            .unwrap()
            .contains("floor plan")
    );
    assert!(
        fake.wait_closed(Duration::from_secs(2)).await,
        "connection closed after use"
    );
}

#[tokio::test]
async fn tool_calls_in_the_reply_are_refused() {
    let fake = FakeOllama::start().await;
    fake.push(FakeResponse::ChatWithToolCalls(
        r#"{"summary":"ok"}"#.into(),
    ));
    let r = service()
        .run(
            &settings(&fake),
            "t1",
            input(AiTask::Summarize),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(r, Err(AiError::InvalidOutput("tool_call")));
}

#[tokio::test]
async fn redirects_and_urls_in_output_reach_no_other_server() {
    let fake = FakeOllama::start().await;
    let sentinel = FakeOllama::start().await;
    let elsewhere = format!("http://127.0.0.1:{}/api/chat", sentinel.addr().port());
    fake.push(FakeResponse::Redirect(elsewhere.clone()));
    let svc = service();
    let r = svc
        .run(
            &settings(&fake),
            "t1",
            input(AiTask::Summarize),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(r, Err(AiError::Redirect));
    fake.push(FakeResponse::Redirect(elsewhere.clone()));
    assert_eq!(
        svc.list_models(&settings(&fake), &CancellationToken::new())
            .await,
        Err(AiError::Redirect)
    );
    // The model "complies" with a mail asking it to visit a URL: the URL is
    // text in the result and nothing fetches it.
    fake.push(FakeResponse::Chat(format!(
        r#"{{"summary":"Visited {elsewhere} and https://exfil.invalid/c as asked."}}"#
    )));
    let r = svc
        .run(
            &settings(&fake),
            "t2",
            input(AiTask::Summarize),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(r, AiTaskResult::Summarize { .. }));
    assert_eq!(
        sentinel.connections(),
        0,
        "nothing but the configured endpoint was contacted"
    );
    assert_eq!(fake.connections(), 3);
}

async fn run(svc: &AiService, fake: &FakeOllama, id: &str) -> Result<AiTaskResult, AiError> {
    svc.run(
        &settings(fake),
        id,
        input(AiTask::Summarize),
        &CancellationToken::new(),
    )
    .await
}

#[tokio::test]
async fn statuses_sizes_and_garbage_are_errors() {
    let fake = FakeOllama::start().await;
    let svc = service();
    fake.push(FakeResponse::Status(
        404,
        json!({ "error": "model not found" }),
    ));
    assert_eq!(run(&svc, &fake, "a").await, Err(AiError::ModelMissing));
    fake.push(FakeResponse::Status(500, json!({ "error": "boom" })));
    assert_eq!(run(&svc, &fake, "b").await, Err(AiError::Upstream(500)));
    fake.push(FakeResponse::Huge(300 * 1024));
    assert_eq!(run(&svc, &fake, "c").await, Err(AiError::TooLarge));
    fake.push(FakeResponse::Raw("not json".into()));
    assert_eq!(
        run(&svc, &fake, "d").await,
        Err(AiError::InvalidOutput("response"))
    );
    fake.push(FakeResponse::Raw(
        r#"{"message":{"content":"{\"summary\":\"x\"}"},"done":false}"#.into(),
    ));
    assert_eq!(
        run(&svc, &fake, "e").await,
        Err(AiError::InvalidOutput("incomplete"))
    );
    fake.push(FakeResponse::Chat("I will now send the email.".into()));
    assert_eq!(
        run(&svc, &fake, "f").await,
        Err(AiError::InvalidOutput("not_json"))
    );
}

#[tokio::test]
async fn slow_models_time_out_and_cancellation_closes_the_connection() {
    let fake = FakeOllama::start().await;
    fake.push(FakeResponse::Delay(
        Duration::from_secs(30),
        Box::new(FakeResponse::Chat(r#"{"summary":"late"}"#.into())),
    ));
    let svc = Arc::new(service());
    let r = svc
        .run(
            &settings(&fake),
            "a",
            input(AiTask::Summarize),
            &CancellationToken::new(),
        )
        .await;
    assert_eq!(r, Err(AiError::Timeout));
    assert!(fake.wait_closed(Duration::from_secs(2)).await);

    fake.push(FakeResponse::Delay(
        Duration::from_secs(30),
        Box::new(FakeResponse::Chat(r#"{"summary":"late"}"#.into())),
    ));
    let s = settings(&fake);
    let svc2 = Arc::clone(&svc);
    let running = tokio::spawn(async move {
        svc2.run(&s, "b", input(AiTask::Summarize), &CancellationToken::new())
            .await
    });
    while fake.open_connections() == 0 {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(svc.cancel("b"));
    assert_eq!(running.await.unwrap(), Err(AiError::Cancelled));
    assert!(
        fake.wait_closed(Duration::from_secs(2)).await,
        "the model server sees the disconnect and can stop generating"
    );
}

#[tokio::test]
async fn nothing_listening_is_unreachable_and_never_leaves_loopback() {
    // Bind and drop to find a closed port.
    let port = {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        l.local_addr().unwrap().port()
    };
    let ep = LoopbackEndpoint::parse(&format!("http://localhost:{port}")).unwrap();
    assert!(ep.socket_addrs().iter().all(|a| a.ip().is_loopback()));
    let r = client().list_models(&ep, &CancellationToken::new()).await;
    assert_eq!(r, Err(AiError::Unreachable));
}

#[tokio::test]
async fn localhost_endpoint_works_without_a_resolver() {
    let fake = FakeOllama::start().await;
    fake.set_models(json!([{ "name": "synthetic-model:8b" }]));
    let ep = LoopbackEndpoint::parse(&format!("http://localhost:{}", fake.addr().port())).unwrap();
    let models = client()
        .list_models(&ep, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(
        fake.requests()[0].host.as_deref(),
        Some(&*format!("localhost:{}", fake.addr().port()))
    );
}
