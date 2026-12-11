//! A valid sample request for every route of the table.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use offtray_contracts::routes::{Route, RouteName};
use serde_json::{Value, json};

use super::Seed;
use super::engine::example;

/// One sample request.
#[derive(Debug, Clone)]
pub struct Sample {
    pub method: &'static str,
    pub path: String,
    pub body: Option<Value>,
    /// Raw upload (`addDraftAttachment`).
    pub raw: Option<Vec<u8>>,
}

pub const OP_ID: &str = "op_7f3c9a1e-5b2d-4c8e-9f10-2a3b4c5d6e7f";

fn fill(route: &Route, seed: &Seed, values: &[(&str, String)]) -> String {
    let mut path = route.full_path();
    for (name, value) in values {
        path = path.replace(&format!("{{{name}}}"), value);
    }
    let _ = seed;
    path
}

/// The sample of `route`. Ids point at seeded data.
pub fn sample(route: &Route, seed: &Seed) -> Sample {
    use RouteName as R;
    let p = |values: &[(&str, String)]| fill(route, seed, values);
    let (path, body): (String, Option<Value>) = match route.name {
        R::DesktopExchange => (
            p(&[]),
            Some(json!({ "bootstrapSecret": super::BOOTSTRAP, "deviceName": "This Mac" })),
        ),
        R::Enroll => (
            p(&[]),
            Some(json!({ "code": "AAAA-BBBB-CCCC", "deviceName": "Phone" })),
        ),
        R::PasskeyRegisterVerify => (
            p(&[]),
            Some(json!({ "challengeId": "c", "name": "Key", "credential": {} })),
        ),
        R::PasskeyLoginVerify => (
            p(&[]),
            Some(json!({ "challengeId": "c", "deviceName": "Phone", "credential": {} })),
        ),
        R::DeletePasskey => (p(&[("passkeyId", "pk-unknown".into())]), None),
        R::RecoverySignIn => (
            p(&[]),
            Some(json!({ "code": "AAAA-BBBB-CCCC-DDDD-EEEE-FFFF-GGGG", "deviceName": "Phone" })),
        ),
        R::UpdateHostConfig => (
            p(&[]),
            Some(json!({ "origins": [], "relyingPartyId": null })),
        ),
        R::RevokeDevice => (p(&[("sessionId", "unknownSession01".into())]), None),
        R::UpdatePreferences => (p(&[]), Some(json!({ "theme": "dark" }))),
        R::TestAccount => (
            p(&[]),
            Some(
                serde_json::to_value(example::<offtray_contracts::api::ImapSmtpSettings>(
                    "ImapSmtpSettings",
                    0,
                ))
                .unwrap(),
            ),
        ),
        R::CreateAccount => (p(&[]), Some(json!({ "provider": "mock" }))),
        R::UpdateAccount => (
            p(&[("accountId", seed.account_a.to_string())]),
            Some(json!({ "displayName": "Renamed" })),
        ),
        R::ReauthorizeAccount => (
            p(&[("accountId", seed.account_a.to_string())]),
            Some(json!({ "provider": "imap-smtp", "password": "synthetic-app-pass" })),
        ),
        R::DeleteAccount | R::SyncAccount => {
            (p(&[("accountId", seed.account_a.to_string())]), None)
        }
        R::ListMailboxes | R::ListDrafts => {
            (format!("{}?accountId={}", p(&[]), seed.account_a), None)
        }
        R::StartOAuth => (
            p(&[]),
            Some(
                json!({ "provider": "gmail", "clientId": "synthetic-client-id.apps.example.com" }),
            ),
        ),
        R::GetOAuthAuthorization => (p(&[("authorizationId", "auth-1".into())]), None),
        R::OauthCallback => (
            format!("{}?state=good-state&code=synthetic-code", p(&[])),
            None,
        ),
        R::ListConversations => (format!("{}?view=inbox&limit=20", p(&[])), None),
        R::GetConversation => (p(&[("conversationId", seed.conv_a.to_string())]), None),
        R::GetMessageBody | R::GetMessageHeaders | R::GetMessageSource => {
            (p(&[("messageId", seed.msg_a.to_string())]), None)
        }
        R::GetAttachment => (
            p(&[
                ("messageId", seed.msg_a.to_string()),
                ("attachmentId", seed.att_pdf.to_string()),
            ]),
            None,
        ),
        R::Search => (format!("{}?q=synthetic", p(&[])), None),
        R::PerformAction => (
            p(&[]),
            Some(
                json!({ "operationId": OP_ID, "type": "done", "conversationIds": [seed.conv_a.to_string()] }),
            ),
        ),
        R::UndoAction => (p(&[("operationId", OP_ID.into())]), None),
        R::CreateDraft => (
            p(&[]),
            Some(json!({ "accountId": seed.account_a.to_string(), "kind": "new" })),
        ),
        R::GetDraft | R::DeleteDraft | R::AddDraftAttachment => {
            (p(&[("draftId", seed.draft_a.to_string())]), None)
        }
        R::UpdateDraft => (
            p(&[("draftId", seed.draft_a.to_string())]),
            Some(json!({ "expectedRevision": 1, "content": examples_draft_content() })),
        ),
        R::RemoveDraftAttachment => (
            p(&[
                ("draftId", seed.draft_a.to_string()),
                ("attachmentId", seed.att_pdf.to_string()),
            ]),
            None,
        ),
        R::SuggestRecipients => (format!("{}?q=sy", p(&[])), None),
        R::SendDraft => (
            p(&[("draftId", seed.draft_a.to_string())]),
            Some(json!({ "idempotencyKey": OP_ID, "expectedRevision": 1 })),
        ),
        R::CancelOutboxItem => (p(&[("outboxId", "outbox01".into())]), None),
        R::ResolveOutboxItem => (
            p(&[("outboxId", "outbox01".into())]),
            Some(json!({ "action": "mark_sent" })),
        ),
        R::UpdateAiSettings => (
            p(&[]),
            Some(json!({ "enabled": false, "endpoint": "http://127.0.0.1:11434", "model": null })),
        ),
        R::RunAiTask => (
            p(&[]),
            Some(
                json!({ "taskId": OP_ID, "task": "summarize", "conversationId": seed.conv_a.to_string() }),
            ),
        ),
        R::CancelAiTask => (p(&[("taskId", OP_ID.into())]), None),
        R::CreatePushSubscription => (p(&[]), Some(super::push::sample_subscription())),
        R::DeletePushSubscription => (p(&[("subscriptionId", "pushsub01".into())]), None),
        R::UpdatePushPreferences => (p(&[]), Some(json!({ "includeCount": true }))),
        R::CreateFolder => (
            p(&[]),
            Some(json!({ "name": "Receipts", "colorIndex": 2, "skipInbox": true })),
        ),
        R::UpdateFolder => (
            p(&[("folderId", "fld-unknown".into())]),
            Some(json!({ "name": "Renamed" })),
        ),
        R::DeleteFolder => (p(&[("folderId", "fld-unknown".into())]), None),
        R::CreateFolderRule => (
            p(&[("folderId", "fld-unknown".into())]),
            Some(json!({ "kind": "domain", "value": "example.org", "accountId": null })),
        ),
        R::DeleteFolderRule => (
            p(&[
                ("folderId", "fld-unknown".into()),
                ("ruleId", "rule-unknown".into()),
            ]),
            None,
        ),
        _ => (p(&[]), None),
    };
    let raw = (route.name == R::AddDraftAttachment).then(|| b"synthetic file".to_vec());
    Sample {
        method: route.method.as_str(),
        path,
        body,
        raw,
    }
}

fn examples_draft_content() -> Value {
    serde_json::to_value(example::<offtray_contracts::domain::DraftContent>(
        "DraftContent",
        0,
    ))
    .unwrap()
}

/// The sample with one path parameter replaced by `value`.
pub fn with_param(route: &Route, seed: &Seed, name: &str, value: &str) -> String {
    let s = sample(route, seed);
    let mut path = route.full_path();
    let filled = sample_params(route, seed);
    for (k, v) in filled {
        let v = if k == name { value.to_owned() } else { v };
        path = path.replace(&format!("{{{k}}}"), &v);
    }
    match s.path.split_once('?') {
        Some((_, q)) => format!("{path}?{q}"),
        None => path,
    }
}

/// The parameter values the sample uses.
pub fn sample_params(route: &Route, seed: &Seed) -> Vec<(String, String)> {
    let full = sample(route, seed).path;
    let full = full.split('?').next().unwrap_or("").to_owned();
    let template = route.full_path();
    let template: Vec<&str> = template.split('/').collect();
    let actual: Vec<&str> = full.split('/').collect();
    template
        .iter()
        .zip(actual.iter())
        .filter_map(|(t, a)| {
            t.strip_prefix('{')
                .and_then(|t| t.strip_suffix('}'))
                .map(|n| (n.to_owned(), (*a).to_owned()))
        })
        .collect()
}
