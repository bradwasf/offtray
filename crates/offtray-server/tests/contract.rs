//! Contract tests: the real JSON responses of every route, from a real
//! server, validate against `packages/contracts/openapi.json` (JSON Schema
//! 2020-12, formats on). Non-JSON routes are checked for status and type.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

#[path = "support/authenticator.rs"]
mod authenticator;
mod common;

use std::collections::BTreeSet;
use std::sync::OnceLock;
use std::time::Duration;

use authenticator::{Alg, SoftAuthenticator};
use common::http::Resp;
use common::routes::{OP_ID, sample};
use common::{BOOTSTRAP, Client, Options, REMOTE_ORIGIN, TestServer};
use offtray_ai::fake::{FakeOllama, FakeResponse};
use offtray_contracts::api::ServerMode;
use offtray_contracts::routes::{ROUTES, RouteName};
use serde_json::{Value, json};

const OPENAPI: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../packages/contracts/openapi.json"
));

fn openapi() -> &'static Value {
    static DOC: OnceLock<Value> = OnceLock::new();
    DOC.get_or_init(|| serde_json::from_str(OPENAPI).unwrap())
}

fn validate(pointer: &str, instance: &Value, context: &str) {
    let root = json!({
        "$schema": "https://json-schema.org/draft/2020-12/schema",
        "$ref": pointer,
        "components": openapi()["components"],
    });
    let v = jsonschema::Validator::options()
        .with_draft(jsonschema::Draft::Draft202012)
        .should_validate_formats(true)
        .build(&root)
        .unwrap();
    let errors: Vec<String> = v
        .iter_errors(instance)
        .map(|e| format!("{e} at {}", e.instance_path()))
        .collect();
    assert!(
        errors.is_empty(),
        "{context}: {instance} violates {pointer}:\n  {}",
        errors.join("\n  ")
    );
}

/// `(status, content type, schema pointer)` of the success response.
fn success_of(name: RouteName) -> (u16, Option<String>, Option<String>) {
    for (_, ops) in openapi()["paths"].as_object().unwrap() {
        for (_, op) in ops.as_object().unwrap() {
            if op["operationId"] != name.as_str() {
                continue;
            }
            let responses = op["responses"].as_object().unwrap();
            let (code, resp) = responses.iter().find(|(k, _)| *k != "default").unwrap();
            let status: u16 = code.parse().unwrap();
            let content = resp["content"].as_object();
            let ct = content.and_then(|c| c.keys().next().cloned());
            let pointer = content
                .and_then(|c| c.values().next())
                .and_then(|m| m["schema"]["$ref"].as_str())
                .map(str::to_owned);
            return (status, ct, pointer);
        }
    }
    panic!("{name} not in openapi.json");
}

struct Checker {
    covered: BTreeSet<RouteName>,
}

impl Checker {
    fn check(&mut self, name: RouteName, r: &Resp) {
        let (status, ct, pointer) = success_of(name);
        assert_eq!(r.status, status, "{name}: {}", r.text());
        match ct.as_deref() {
            Some("application/json") => {
                assert_eq!(r.header("content-type"), Some("application/json"), "{name}");
                validate(pointer.as_deref().unwrap(), &r.json(), name.as_str());
            }
            Some("text/html") => {
                assert!(r.header("content-type").unwrap().starts_with("text/html"));
            }
            Some("application/octet-stream") => {
                assert!(r.header("content-type").is_some());
            }
            Some(other) => panic!("{name}: unexpected {other}"),
            None => assert!(r.body.is_empty(), "{name}: 204 with a body"),
        }
        self.covered.insert(name);
    }
}

async fn call(c: &Client, server: &TestServer, name: RouteName) -> Resp {
    let route = name.route();
    let s = sample(route, &server.seed);
    let mut req = c.req(s.method, &s.path);
    if let Some(b) = &s.body {
        req = req.json(b);
    }
    if let Some(raw) = s.raw {
        req = req
            .header("Content-Type", "text/plain")
            .header("X-Filename", "notes.txt")
            .body(raw);
    }
    c.send(&req).await
}

#[tokio::test]
async fn every_route_answers_per_the_contract() {
    let server = TestServer::with(Options {
        mode: ServerMode::DesktopHost,
        remote_origin: true,
        ..Options::default()
    })
    .await;
    let mut k = Checker {
        covered: BTreeSet::new(),
    };
    let anon = server.client();
    k.check(RouteName::GetMeta, &anon.get("/api/v1/meta").await);

    // Desktop exchange (the app), then everything else as that session.
    let mut app = server.client();
    let r = app
        .post(
            "/api/v1/auth/desktop/exchange",
            &json!({ "bootstrapSecret": BOOTSTRAP, "deviceName": "This Mac" }),
        )
        .await;
    k.check(RouteName::DesktopExchange, &r);
    app.adopt(&r);
    k.check(
        RouteName::GetSession,
        &app.get("/api/v1/auth/session").await,
    );

    // Pairing a remote browser (registered HTTPS origin).
    let r = app
        .send(&app.req("POST", "/api/v1/auth/pairing-codes"))
        .await;
    k.check(RouteName::CreatePairingCode, &r);
    let mut remote = server.remote_client();
    let r = remote
        .enroll(r.json()["code"].as_str().unwrap(), "Browser")
        .await;
    k.check(RouteName::Enroll, &r);

    // Passkeys.
    let r = remote
        .send(&remote.req("POST", "/api/v1/auth/passkeys/register/options"))
        .await;
    k.check(RouteName::PasskeyRegisterOptions, &r);
    let mut authn = SoftAuthenticator::new(Alg::Es256);
    let cred = authn.create(r.json()["options"].as_object().unwrap(), REMOTE_ORIGIN);
    let r = remote
        .post(
            "/api/v1/auth/passkeys/register/verify",
            &json!({ "challengeId": r.json()["challengeId"], "name": "Key", "credential": cred }),
        )
        .await;
    k.check(RouteName::PasskeyRegisterVerify, &r);
    let passkey_id = r.json()["passkey"]["id"].as_str().unwrap().to_owned();
    remote.adopt(&r);
    remote.refresh().await;
    k.check(
        RouteName::ListPasskeys,
        &remote.get("/api/v1/auth/passkeys").await,
    );
    let other = server.remote_client();
    let r = other
        .post("/api/v1/auth/passkeys/login/options", &json!({}))
        .await;
    k.check(RouteName::PasskeyLoginOptions, &r);
    let assertion = authn.get(r.json()["options"].as_object().unwrap(), REMOTE_ORIGIN);
    let r = other
        .post(
            "/api/v1/auth/passkeys/login/verify",
            &json!({ "challengeId": r.json()["challengeId"], "deviceName": "Phone", "credential": assertion }),
        )
        .await;
    k.check(RouteName::PasskeyLoginVerify, &r);

    // Recovery codes.
    let r = app
        .send(&app.req("POST", "/api/v1/auth/recovery-codes"))
        .await;
    k.check(RouteName::RegenerateRecoveryCodes, &r);
    let code = r.json()["codes"][0].as_str().unwrap().to_owned();
    k.check(
        RouteName::GetRecoveryStatus,
        &app.get("/api/v1/auth/recovery-codes").await,
    );
    let r = server
        .client()
        .post(
            "/api/v1/auth/recovery",
            &json!({ "code": code, "deviceName": "Recovered" }),
        )
        .await;
    k.check(RouteName::RecoverySignIn, &r);
    let recovered_id = r.json()["sessionId"].as_str().unwrap().to_owned();

    // Host configuration, devices.
    let r = app.get("/api/v1/host").await;
    k.check(RouteName::GetHostConfig, &r);
    let cfg = r.json();
    let r = app
        .send(&app.req("PUT", "/api/v1/host").json(&json!({
            "origins": cfg["origins"],
            "relyingPartyId": cfg["relyingPartyId"],
        })))
        .await;
    k.check(RouteName::UpdateHostConfig, &r);
    k.check(
        RouteName::ListDevices,
        &app.get("/api/v1/auth/devices").await,
    );
    let r = app
        .send(&app.req("DELETE", &format!("/api/v1/auth/devices/{recovered_id}")))
        .await;
    k.check(RouteName::RevokeDevice, &r);

    // Local AI, against a fake Ollama bound to loopback in this test.
    let ollama = FakeOllama::start().await;
    ollama.set_models(json!([{ "name": "synthetic-model:8b", "size": 1_000_000 }]));
    let r = app
        .send(&app.req("PUT", "/api/v1/ai/settings").json(&json!({
            "enabled": true,
            "endpoint": ollama.endpoint(),
            "model": "synthetic-model:8b",
        })))
        .await;
    k.check(RouteName::UpdateAiSettings, &r);
    k.check(
        RouteName::GetAiSettings,
        &app.get("/api/v1/ai/settings").await,
    );
    k.check(RouteName::ListAiModels, &app.get("/api/v1/ai/models").await);
    ollama.push(FakeResponse::Chat(
        json!({ "summary": "A synthetic summary." }).to_string(),
    ));
    let r = call(&app, &server, RouteName::RunAiTask).await;
    k.check(RouteName::RunAiTask, &r);
    let r = call(&app, &server, RouteName::CancelAiTask).await;
    k.check(RouteName::CancelAiTask, &r);

    // Everything with a sample request, as the app.
    let simple = [
        RouteName::GetStatus,
        RouteName::GetPreferences,
        RouteName::UpdatePreferences,
        RouteName::GetProviderCatalog,
        RouteName::ListAccounts,
        RouteName::TestAccount,
        RouteName::CreateAccount,
        RouteName::UpdateAccount,
        RouteName::SyncAccount,
        RouteName::ReauthorizeAccount,
        RouteName::ListMailboxes,
        RouteName::GetOAuthRedirect,
        RouteName::StartOAuth,
        RouteName::GetOAuthAuthorization,
        RouteName::OauthCallback,
        RouteName::ListConversations,
        RouteName::GetViewCounts,
        RouteName::GetConversation,
        RouteName::GetMessageBody,
        RouteName::GetMessageHeaders,
        RouteName::GetAttachment,
        RouteName::GetMessageSource,
        RouteName::Search,
        RouteName::PerformAction,
        RouteName::UndoAction,
        RouteName::ListDrafts,
        RouteName::CreateDraft,
        RouteName::GetDraft,
        RouteName::UpdateDraft,
        RouteName::AddDraftAttachment,
        RouteName::RemoveDraftAttachment,
        RouteName::SuggestRecipients,
        RouteName::SendDraft,
        RouteName::ListOutbox,
        RouteName::CancelOutboxItem,
        RouteName::ResolveOutboxItem,
        RouteName::DeleteDraft,
    ];
    for name in simple {
        let r = call(&app, &server, name).await;
        k.check(name, &r);
    }
    assert_eq!(OP_ID.len(), 39);

    // The event stream: text/event-stream; its events validate too.
    let mut stream = app.events().await;
    assert_eq!(stream.status, 200);
    assert_eq!(stream.header("content-type"), Some("text/event-stream"));
    let hello = stream.next_event(Duration::from_secs(5)).await.unwrap();
    validate("#/components/schemas/ServerEvent", &hello, "hello");
    server
        .engine
        .events
        .send(offtray_contracts::events::ServerEvent::NewMail {
            account_id: server.seed.account_a.clone(),
            count: 1,
        })
        .unwrap();
    let ev = stream.next_event(Duration::from_secs(5)).await.unwrap();
    validate("#/components/schemas/ServerEvent", &ev, "new_mail");
    k.covered.insert(RouteName::Events);

    // Web Push, against the local fake push service.
    let _fake = common::push::install_fake(&server, common::push::fast_config()).await;
    let r = app.send(&app.req("POST", "/api/v1/push/key")).await;
    k.check(RouteName::EnablePush, &r);
    let sub = offtray_push::testing::Subscriber::generate();
    let r = app
        .post(
            "/api/v1/push/subscriptions",
            &common::push::subscription(&sub, "contract"),
        )
        .await;
    k.check(RouteName::CreatePushSubscription, &r);
    let sub_id = r.json()["id"].as_str().unwrap().to_owned();
    k.check(RouteName::GetPushState, &app.get("/api/v1/push").await);
    let r = app.send(&app.req("POST", "/api/v1/push/test")).await;
    k.check(RouteName::TestPush, &r);
    let r = app
        .send(
            &app.req("PATCH", "/api/v1/push/preferences")
                .json(&json!({ "includeCount": true, "quietHours": { "start": 22, "end": 7 } })),
        )
        .await;
    k.check(RouteName::UpdatePushPreferences, &r);
    let r = app
        .send(&app.req("DELETE", &format!("/api/v1/push/subscriptions/{sub_id}")))
        .await;
    k.check(RouteName::DeletePushSubscription, &r);

    // App-only folders (ADR 0025): a real folder, a rule, then their removal.
    let r = call(&app, &server, RouteName::CreateFolder).await;
    k.check(RouteName::CreateFolder, &r);
    let folder_id = r.json()["id"].as_str().unwrap().to_owned();
    let folders = format!("/api/v1/folders/{folder_id}");
    let r = app
        .send(
            &app.req("PATCH", &folders)
                .json(&json!({ "name": "Paperwork", "position": 0 })),
        )
        .await;
    k.check(RouteName::UpdateFolder, &r);
    let r = app
        .post(
            &format!("{folders}/rules"),
            &json!({
                "kind": "sender",
                "value": "Sender@Example.org",
                "accountId": server.seed.account_a.to_string(),
                "applyToExisting": true,
            }),
        )
        .await;
    k.check(RouteName::CreateFolderRule, &r);
    let rule_id = r.json()["rule"]["id"].as_str().unwrap().to_owned();
    let r = call(&app, &server, RouteName::ListFolders).await;
    k.check(RouteName::ListFolders, &r);
    let r = app
        .send(&app.req("DELETE", &format!("{folders}/rules/{rule_id}")))
        .await;
    k.check(RouteName::DeleteFolderRule, &r);
    let r = app.send(&app.req("DELETE", &folders)).await;
    k.check(RouteName::DeleteFolder, &r);

    // Deletions and sign-out last.
    let r = app
        .send(&app.req("DELETE", "/api/v1/auth/pairing-codes"))
        .await;
    k.check(RouteName::CancelPairingCodes, &r);
    let r = app
        .send(&app.req("DELETE", &format!("/api/v1/auth/passkeys/{passkey_id}")))
        .await;
    k.check(RouteName::DeletePasskey, &r);
    let r = call(&app, &server, RouteName::DeleteAccount).await;
    k.check(RouteName::DeleteAccount, &r);
    let r = app.send(&app.req("POST", "/api/v1/auth/logout")).await;
    k.check(RouteName::Logout, &r);
    let ended = stream.next_event(Duration::from_secs(5)).await.unwrap();
    validate("#/components/schemas/ServerEvent", &ended, "session_ended");

    let all: BTreeSet<RouteName> = ROUTES.iter().map(|r| r.name).collect();
    let missing: Vec<_> = all.difference(&k.covered).collect();
    assert!(missing.is_empty(), "not covered: {missing:?}");
    server.stop().await;
}

#[tokio::test]
async fn error_bodies_and_health_follow_the_contract() {
    let server = TestServer::start().await;
    let c = server.client();
    let s = server.signed_in().await;
    let errors = vec![
        c.get("/api/v1/auth/session").await,
        c.get("/api/v1/nope").await,
        c.send(&c.req("POST", "/api/v1/auth/logout").without("Origin"))
            .await,
        s.send(&s.req("POST", "/api/v1/auth/logout").without("X-CSRF-Token"))
            .await,
        s.get("/api/v1/conversations").await,
        s.get("/api/v1/conversations/01JK3V7Q9ZUNKNOWN0000000001")
            .await,
        c.send(&c.req("GET", "/").set("Host", "evil.example")).await,
        c.post("/api/v1/auth/passkeys/login/options", &json!({}))
            .await,
    ];
    for r in &errors {
        assert!(r.status >= 400);
        let v = r.json();
        validate("#/components/schemas/ApiError", &v, &r.text());
        let code: offtray_contracts::ApiErrorCode =
            serde_json::from_value(v["error"]["code"].clone()).unwrap();
        assert_eq!(code.http_status(), r.status, "{}", r.text());
    }
    let health = c.get("/healthz").await;
    let parsed: offtray_contracts::api::Health = serde_json::from_slice(&health.body).unwrap();
    assert_eq!(parsed, offtray_contracts::api::Health::default());
    server.stop().await;
}
