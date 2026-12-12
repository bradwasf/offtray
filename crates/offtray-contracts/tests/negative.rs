//! Inputs the contract forbids are rejected, by `serde` (shape) or by
//! `validate()` (bounds), and the JSON Schemas reject them too.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::needless_pass_by_value,
    clippy::similar_names
)]

mod common;

use offtray_contracts::ai::{AiSettings, AiTaskRequest, AiTaskResult};
use offtray_contracts::api::*;
use offtray_contracts::domain::*;
use offtray_contracts::events::ServerEvent;
use offtray_contracts::ids::*;
use offtray_contracts::provider::{ProviderMutation, SecretKey, SyncChange};
use offtray_contracts::push::*;
use offtray_contracts::validate::{Validate, parse_json, utf16_len};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use common::{component_pointer, examples_of, schema_rejects};

fn rejects<T: DeserializeOwned + std::fmt::Debug>(value: Value) {
    let result = serde_json::from_value::<T>(value.clone());
    assert!(
        result.is_err(),
        "{} accepted {value}: {result:?}",
        std::any::type_name::<T>()
    );
}

fn invalid<T: DeserializeOwned + Validate + std::fmt::Debug>(value: Value, path: &str) {
    let parsed: T = serde_json::from_value(value.clone())
        .unwrap_or_else(|e| panic!("{value} should deserialize: {e}"));
    let errors = parsed
        .validate()
        .expect_err(&format!("{value} should fail validate()"));
    assert!(
        errors.has_path(path),
        "{value}: expected an error at {path:?}, got {errors}"
    );
}

fn example(component: &str, index: usize) -> Value {
    examples_of(component).swap_remove(index).2
}

fn with(mut base: Value, key: &str, value: Value) -> Value {
    base.as_object_mut().unwrap().insert(key.to_owned(), value);
    base
}

fn without(mut base: Value, key: &str) -> Value {
    base.as_object_mut().unwrap().remove(key);
    base
}

/// Every object-valued golden example gains an unknown key: Rust rejects it
/// and so does the schema (`additionalProperties: false`).
#[test]
fn unknown_fields_are_rejected_everywhere() {
    macro_rules! check {
        ($($name:literal => $ty:ty,)*) => {$(
            for (example, _, canonical) in examples_of($name) {
                if canonical.is_object() {
                    let bad = with(canonical, "unexpectedField", json!(1));
                    assert!(
                        serde_json::from_value::<$ty>(bad.clone()).is_err(),
                        "{}/{example} accepted an unknown field", $name
                    );
                    assert!(schema_rejects(&component_pointer($name), &bad), "schema {} accepted it", $name);
                }
            }
        )*};
    }
    check! {
        "DesktopExchangeRequest" => DesktopExchangeRequest,
        "EnrollRequest" => EnrollRequest,
        "PasskeyRegisterVerify" => PasskeyRegisterVerify,
        "PasskeyLoginVerify" => PasskeyLoginVerify,
        "RecoverySignIn" => RecoverySignIn,
        "UpdateHostConfig" => UpdateHostConfig,
        "AiSettings" => AiSettings,
        "AiTaskRequest" => AiTaskRequest,
        "AiTaskResult" => AiTaskResult,
        "ImapSmtpSettings" => ImapSmtpSettings,
        "CreateAccountRequest" => CreateAccountRequest,
        "ReauthorizeAccountRequest" => ReauthorizeAccountRequest,
        "ConversationListQuery" => ConversationListQuery,
        "MessageBodyQuery" => MessageBodyQuery,
        "ActionRequest" => ActionRequest,
        "CreateDraftRequest" => CreateDraftRequest,
        "UpdateDraftRequest" => UpdateDraftRequest,
        "SendDraftRequest" => SendDraftRequest,
        "SearchQuery" => SearchQuery,
        "RecipientSuggestQuery" => RecipientSuggestQuery,
        "StartOAuthRequest" => StartOAuthRequest,
        "UpdatePreferencesBody" => PreferencesPatch,
        "UpdatePushPreferencesBody" => PushPreferencesPatch,
        "PushSubscribeRequest" => PushSubscribeRequest,
        "PushPreferences" => PushPreferences,
        "PushState" => PushState,
        "UpdateAccountBody" => UpdateAccountRequest,
        "ListMailboxesQuery" => AccountFilterQuery,
        "OauthCallbackQuery" => OAuthCallbackQuery,
        "GetAttachmentQuery" => AttachmentQuery,
        // responses and domain types are strict too
        "Account" => Account,
        "ConversationSummary" => ConversationSummary,
        "MessageSummary" => MessageSummary,
        "Draft" => Draft,
        "Preferences" => Preferences,
        "ServerEvent" => ServerEvent,
        "SessionInfo" => SessionInfo,
        "ViewCounts" => ViewCounts,
    }
}

#[test]
fn unknown_nested_fields_are_rejected() {
    let mut settings = example("ImapSmtpSettings", 0);
    settings["imap"]["plaintext"] = json!(true);
    rejects::<ImapSmtpSettings>(settings);
    let mut create = example("CreateAccountRequest", 2);
    create["settings"]["auth"]["token"] = json!("x");
    rejects::<CreateAccountRequest>(create);
    let mut prefs = example("Preferences", 0);
    prefs["notifications"]["sound"] = json!(true);
    rejects::<Preferences>(prefs);
}

#[test]
fn null_and_absent_follow_zod() {
    // .nullable(): the key is required.
    rejects::<EmailAddress>(json!({"address": "a@example.com"}));
    rejects::<SyncState>(without(example("SyncState", 0), "tls"));
    rejects::<Draft>(without(example("Draft", 0), "bodyHtml"));
    // .optional(): null is not a value.
    rejects::<ActionRequest>(with(example("ActionRequest", 0), "mailboxId", Value::Null));
    rejects::<ConversationListQuery>(json!({"view": "inbox", "cursor": null}));
    rejects::<offtray_contracts::ApiError>(
        json!({"error": {"code": "internal", "message": "", "requestId": "r", "details": null}}),
    );
    rejects::<UpdateAccountRequest>(json!({"displayName": null}));
    // .optional() of a nullable field (partial): null is a value.
    let patch: DraftContentPatch = serde_json::from_value(json!({"bodyHtml": null})).unwrap();
    assert_eq!(patch.body_html, Some(None));
    // .nullable().default(null): absent, null and a value are all fine.
    let send: SendDraftRequest =
        serde_json::from_value(json!({"idempotencyKey": "k", "expectedRevision": 1})).unwrap();
    assert_eq!(send.send_at, None);
    // required non-null fields stay required.
    rejects::<ActionRequest>(without(example("ActionRequest", 0), "type"));
    rejects::<EmailAddress>(json!({"name": null, "address": null}));
}

#[test]
fn out_of_range_and_over_length_values_are_rejected() {
    // limits
    invalid::<ConversationListQuery>(json!({"view": "inbox", "limit": 0}), "limit");
    invalid::<ConversationListQuery>(json!({"view": "inbox", "limit": 201}), "limit");
    invalid::<SearchQuery>(json!({"q": "x", "limit": 101}), "limit");
    invalid::<RecipientSuggestQuery>(json!({"q": "x", "limit": 21}), "limit");
    // strings
    invalid::<SearchQuery>(json!({"q": ""}), "q");
    invalid::<SearchQuery>(json!({"q": "x".repeat(513)}), "q");
    invalid::<DesktopExchangeRequest>(
        json!({"bootstrapSecret": "short", "deviceName": "d"}),
        "bootstrapSecret",
    );
    invalid::<DesktopExchangeRequest>(
        json!({"bootstrapSecret": "s".repeat(32), "deviceName": ""}),
        "deviceName",
    );
    invalid::<EnrollRequest>(json!({"code": "1234567", "deviceName": "d"}), "code");
    invalid::<StartOAuthRequest>(
        json!({"provider": "gmail", "clientId": "short"}),
        "clientId",
    );
    invalid::<StartOAuthRequest>(
        json!({"provider": "gmail", "clientId": "long-enough", "clientSecret": ""}),
        "clientSecret",
    );
    invalid::<CreateAccountRequest>(
        with(
            example("CreateAccountRequest", 2),
            "emailAddress",
            json!("ab"),
        ),
        "emailAddress",
    );
    invalid::<EmailAddress>(json!({"name": null, "address": "a".repeat(321)}), "address");
    // UTF-16 code units, like JavaScript: 32 astral characters are 64 units.
    let ok = "\u{1F4E7}".repeat(32);
    assert_eq!(utf16_len(&ok), 64);
    serde_json::from_value::<DesktopExchangeRequest>(
        json!({"bootstrapSecret": "s".repeat(32), "deviceName": ok}),
    )
    .unwrap()
    .validate()
    .unwrap();
    invalid::<DesktopExchangeRequest>(
        json!({"bootstrapSecret": "s".repeat(32), "deviceName": "\u{1F4E7}".repeat(33)}),
        "deviceName",
    );
    // integers
    invalid::<Preferences>(
        with(example("Preferences", 0), "undoSendSeconds", json!(61)),
        "undoSendSeconds",
    );
    let mut prefs = example("Preferences", 0);
    prefs["snooze"]["weekendDay"] = json!(7);
    invalid::<Preferences>(prefs, "snooze.weekendDay");
    invalid::<UpdateAccountRequest>(json!({"colorIndex": 8}), "colorIndex");
    let mut settings = example("ImapSmtpSettings", 0);
    settings["imap"]["port"] = json!(0);
    invalid::<ImapSmtpSettings>(settings.clone(), "imap.port");
    settings["imap"]["port"] = json!(65_536);
    rejects::<ImapSmtpSettings>(settings);
    // smtpUsername / imapUsernameFallback: optional, never null, bounded.
    let auth = example("PasswordAuth", 0);
    let parsed: PasswordAuth = serde_json::from_value(auth.clone()).unwrap();
    assert_eq!(parsed.smtp_username, None);
    assert_eq!(parsed.imap_username_fallback, None);
    for key in ["smtpUsername", "imapUsernameFallback"] {
        rejects::<PasswordAuth>(with(auth.clone(), key, Value::Null));
        assert!(schema_rejects(
            &component_pointer("PasswordAuth"),
            &with(auth.clone(), key, Value::Null)
        ));
        invalid::<PasswordAuth>(with(auth.clone(), key, json!("a".repeat(321))), key);
    }
    invalid::<PasswordAuth>(
        with(auth.clone(), "smtpUsername", json!("")),
        "smtpUsername",
    );
    invalid::<PasswordAuth>(
        with(auth.clone(), "imapUsernameFallback", json!("a@")),
        "imapUsernameFallback",
    );
    let separate: PasswordAuth = serde_json::from_value(example("PasswordAuth", 1)).unwrap();
    assert_eq!(separate.username, "alice");
    assert_eq!(separate.smtp_username.as_deref(), Some("alice@example.com"));
    assert!(separate.validate().is_ok());
    invalid::<UpdateDraftRequest>(
        with(
            example("UpdateDraftRequest", 0),
            "expectedRevision",
            json!(0),
        ),
        "expectedRevision",
    );
    rejects::<UpdateDraftRequest>(with(
        example("UpdateDraftRequest", 0),
        "expectedRevision",
        json!(-1),
    ));
    rejects::<UpdateDraftRequest>(with(
        example("UpdateDraftRequest", 0),
        "expectedRevision",
        json!(1.5),
    ));
    invalid::<ServerEvent>(
        json!({"type": "new_mail", "accountId": "a", "count": 0}),
        "count",
    );
    invalid::<ConversationSummary>(
        with(example("ConversationSummary", 0), "messageCount", json!(0)),
        "messageCount",
    );
    invalid::<RecoveryStatus>(
        json!({"remaining": 9_007_199_254_740_992_u64, "generatedAt": null}),
        "remaining",
    );
    // arrays
    let ids: Vec<String> = (0..501).map(|i| format!("c{i}")).collect();
    invalid::<ActionRequest>(
        json!({"operationId": "op", "type": "done", "conversationIds": ids}),
        "conversationIds",
    );
    let many: Vec<Value> = (0..501)
        .map(|_| json!({"name": null, "address": "x@example.com"}))
        .collect();
    invalid::<DraftContent>(with(example("DraftContent", 0), "cc", json!(many)), "cc");
    invalid::<UpdateHostConfig>(
        json!({"origins": vec!["https://a.example.com"; 9], "relyingPartyId": null}),
        "origins",
    );
    invalid::<UpdateHostConfig>(
        json!({"origins": ["not a url"], "relyingPartyId": null}),
        "origins.0",
    );
    invalid::<OAuthAuthorization>(
        with(
            example("OAuthAuthorization", 0),
            "redirectUri",
            json!("http://"),
        ),
        "redirectUri",
    );
    // a nested path
    let mut draft = example("UpdateDraftRequest", 0);
    draft["content"]["to"][0]["address"] = json!("a".repeat(400));
    invalid::<UpdateDraftRequest>(draft, "content.to.0.address");
}

#[test]
fn malformed_ids_are_rejected() {
    for bad in [
        "",
        "a b",
        "a/b",
        "caf\u{e9}",
        "x".repeat(65).as_str(),
        "id\n",
        "a.b",
    ] {
        assert!(AccountId::new(bad).is_err(), "{bad:?}");
        rejects::<MessageId>(json!(bad));
        assert!(
            schema_rejects(&component_pointer("MessageId"), &json!(bad)),
            "{bad:?}"
        );
    }
    rejects::<AccountId>(json!(12));
    assert!(AccountId::new("x".repeat(64)).is_ok());
    assert!("A-z_09".parse::<OperationId>().is_ok());
    // path parameters are typed too
    rejects::<DraftPath>(json!({"draftId": "../etc"}));
    let path: PasskeyPath = serde_json::from_value(json!({"passkeyId": ""})).unwrap();
    assert!(path.validate().is_err());
    // cursors
    assert!(Cursor::new("").is_err());
    assert!(Cursor::new("c".repeat(1025)).is_err());
    assert!(Cursor::new("c".repeat(1024)).is_ok());
    // secret keys
    for good in ["a", "account/01hx/imap", "0.b_c-d/e"] {
        assert!(SecretKey::new(good).is_ok(), "{good}");
    }
    for bad in ["", "/a", ".a", "A", "a b", &"a".repeat(129)] {
        assert!(SecretKey::new(bad).is_err(), "{bad:?}");
    }
    rejects::<SecretKey>(json!("Upper"));
}

#[test]
fn non_utc_and_malformed_timestamps_are_rejected() {
    for bad in [
        "2026-01-31T09:30:00+01:00",
        "2026-01-31T09:30:00-00:00",
        "2026-01-31T09:30:00.000+00:00",
        "2026-01-31T09:30:00z",
        "2026-01-31t09:30:00Z",
        "2026-01-31 09:30:00Z",
        "2026-01-31T09:30Z",
        "2026-01-31T09:30:00",
        "2026-01-31T09:30:00.Z",
        "2026-01-31T24:00:00Z",
        "2026-01-31T09:60:00Z",
        "2026-01-31T09:30:60Z",
        "2026-02-30T00:00:00Z",
        "2023-02-29T00:00:00Z",
        "1900-02-29T00:00:00Z",
        "2026-13-01T00:00:00Z",
        "2026-00-01T00:00:00Z",
        "2026-01-00T00:00:00Z",
        "12026-01-01T00:00:00Z",
        "-0001-01-01T00:00:00Z",
        "2026-1-01T00:00:00Z",
        "2026-01-31T09:30:00.12a4Z",
        "",
    ] {
        assert!(Instant::parse(bad).is_err(), "{bad} parsed");
        rejects::<Instant>(json!(bad));
        assert!(
            schema_rejects(&component_pointer("Instant"), &json!(bad)),
            "schema accepted {bad}"
        );
    }
    rejects::<Instant>(json!(1_769_851_800_000_i64));
    rejects::<ActionRequest>(with(
        example("ActionRequest", 3),
        "snoozeUntil",
        json!("2026-02-01T09:00:00+01:00"),
    ));
}

#[test]
fn an_action_needs_a_target() {
    let empty = json!({"operationId": "op", "type": "done"});
    let parsed: ActionRequest = serde_json::from_value(empty.clone()).unwrap();
    let errors = parsed.validate().unwrap_err();
    assert!(errors.has_path(""), "{errors}");
    assert_eq!(
        errors.to_string(),
        "at least one conversation or message is required"
    );
    let explicit =
        json!({"operationId": "op", "type": "done", "conversationIds": [], "messageIds": []});
    let parsed: ActionRequest = serde_json::from_value(explicit).unwrap();
    assert!(parsed.validate().is_err());
    let err = parse_json::<ActionRequest>(empty.to_string().as_bytes()).unwrap_err();
    assert!(err.has_path(""));
}

#[test]
fn list_queries_select_exactly_one_list() {
    invalid::<ConversationListQuery>(json!({}), "");
    invalid::<ConversationListQuery>(json!({"view": "inbox", "mailboxId": "m1"}), "");
    let q: ConversationListQuery = serde_json::from_value(json!({"mailboxId": "m1"})).unwrap();
    assert_eq!(
        q.selector(),
        Some(ListSelector::Mailbox(&"m1".parse().unwrap()))
    );
    q.validate().unwrap();
}

#[test]
fn query_strings_use_string_booleans_and_decimal_numbers() {
    let q: ConversationListQuery = serde_json::from_value(
        json!({"view": "inbox", "unread": "true", "starred": "false", "limit": "25"}),
    )
    .unwrap();
    assert_eq!(
        (q.unread, q.starred, q.limit),
        (Some(true), Some(false), 25)
    );
    for bad in [
        json!(true),
        json!("1"),
        json!("yes"),
        json!("TRUE"),
        json!(""),
    ] {
        rejects::<ConversationListQuery>(json!({"view": "inbox", "unread": bad}));
        rejects::<AttachmentQuery>(json!({"inline": bad}));
    }
    for bad in [
        json!("abc"),
        json!("-1"),
        json!("1e2"),
        json!(" 5"),
        json!(""),
        json!(-3),
        json!(2.5),
    ] {
        rejects::<ConversationListQuery>(json!({"view": "inbox", "limit": bad}));
    }
    let q: SearchQuery = serde_json::from_value(json!({"q": "x", "limit": 10.0})).unwrap();
    assert_eq!(q.limit, 10);
}

#[test]
fn discriminated_unions_reject_bad_tags() {
    rejects::<ServerEvent>(json!({"type": "nope"}));
    rejects::<ServerEvent>(json!({"serverVersion": "1", "apiVersion": "1"}));
    rejects::<ServerEvent>(json!({"type": "Hello", "serverVersion": "1", "apiVersion": "1"}));
    rejects::<ServerEvent>(json!({"type": 1}));
    rejects::<CreateAccountRequest>(json!({"provider": "outlook"}));
    rejects::<CreateAccountRequest>(json!({"provider": "microsoft-graph"}));
    rejects::<CreateAccountRequest>(
        json!({"provider": "microsoft-graph", "authorizationId": "a", "clientSecret": "s"}),
    );
    for bad in [
        "",
        "Common",
        "bad tenant",
        "example",
        "-x.example.com",
        "x..test",
    ] {
        rejects::<StartOAuthRequest>(json!({
            "provider": "microsoft-graph",
            "clientId": "00000000-0000-4000-8000-00000000c1d0",
            "tenant": bad,
        }));
        assert!(schema_rejects(
            &component_pointer("MicrosoftTenant"),
            &json!(bad)
        ));
    }
    rejects::<CreateAccountRequest>(json!({"dataset": "demo"}));
    // a valid tag with another variant's fields
    rejects::<CreateAccountRequest>(json!({"provider": "gmail", "dataset": "demo"}));
    rejects::<SyncChange>(json!({"type": "message_moved", "key": "k"}));
    rejects::<ProviderMutation>(json!({"type": "delete", "keys": ["k"]}));
    for bad in [json!({"type": "nope"}), json!({"provider": "outlook"})] {
        assert!(schema_rejects(&component_pointer("ServerEvent"), &bad));
        assert!(schema_rejects(
            &component_pointer("CreateAccountRequest"),
            &bad
        ));
    }
    // literals
    rejects::<ServerMeta>(with(example("ServerMeta", 0), "product", json!("other")));
    rejects::<Health>(json!({"status": "degraded"}));
    rejects::<PasswordAuth>(json!({"type": "token", "username": "u", "password": "p"}));
}

#[test]
fn parse_json_reports_shape_and_bound_errors() {
    let err = parse_json::<SearchQuery>(b"{not json").unwrap_err();
    assert!(err.has_path(""));
    let err = parse_json::<SearchQuery>(br#"{"q": ""}"#).unwrap_err();
    assert_eq!(err.details()[0].path, "q");
    let ok = parse_json::<SearchQuery>(br#"{"q": "planning"}"#).unwrap();
    assert_eq!(ok.limit, 30);
    let api = offtray_contracts::ApiError::validation(err, "req-1");
    assert_eq!(api.http_status(), 400);
    assert_eq!(api.error.details.as_ref().map(Vec::len), Some(1));
}

#[test]
fn secrets_are_redacted_in_debug_output() {
    let exchange: DesktopExchangeRequest =
        serde_json::from_value(example("DesktopExchangeRequest", 0)).unwrap();
    assert!(!format!("{exchange:?}").contains(&exchange.bootstrap_secret));
    let settings: ImapSmtpSettings =
        serde_json::from_value(example("ImapSmtpSettings", 0)).unwrap();
    assert!(!format!("{settings:?}").contains(&settings.auth.password));
    let session: SessionInfo = serde_json::from_value(example("SessionInfo", 0)).unwrap();
    assert!(!format!("{session:?}").contains(&session.csrf_token));
    let oauth: StartOAuthRequest = serde_json::from_value(example("StartOAuthRequest", 0)).unwrap();
    assert!(!format!("{oauth:?}").contains("synthetic-client-secret"));
    let callback: OAuthCallbackQuery =
        serde_json::from_value(example("OauthCallbackQuery", 0)).unwrap();
    assert!(!format!("{callback:?}").contains("synthetic-code"));
    let codes: RecoveryCodes = serde_json::from_value(example("RecoveryCodes", 0)).unwrap();
    assert!(!format!("{codes:?}").contains(&codes.codes[0]));
}

#[test]
fn reauthorization_requests_are_strict_and_never_print_a_password() {
    // No mock variant: demo accounts have no credentials to renew.
    rejects::<ReauthorizeAccountRequest>(json!({ "provider": "mock" }));
    // The IMAP form changes only the password and the SMTP user name.
    rejects::<ReauthorizeAccountRequest>(json!({
        "provider": "imap-smtp", "password": "synthetic", "username": "someone-else"
    }));
    rejects::<ReauthorizeAccountRequest>(json!({
        "provider": "gmail", "authorizationId": "auth-1", "displayName": "x"
    }));
    rejects::<ReauthorizeAccountRequest>(json!({ "provider": "imap-smtp" }));
    invalid::<ReauthorizeAccountRequest>(
        json!({ "provider": "imap-smtp", "password": "" }),
        "password",
    );
    invalid::<ReauthorizeAccountRequest>(
        json!({ "provider": "imap-smtp", "password": "p", "smtpUsername": "" }),
        "smtpUsername",
    );
    invalid::<ReauthorizeAccountRequest>(
        json!({ "provider": "microsoft-graph", "authorizationId": "" }),
        "authorizationId",
    );
    let r: ReauthorizeAccountRequest = serde_json::from_value(json!({
        "provider": "imap-smtp", "password": "CANARY-reauth-password-71c2"
    }))
    .unwrap();
    assert_eq!(
        r.provider(),
        offtray_contracts::capabilities::ProviderKind::ImapSmtp
    );
    assert_eq!(r.authorization_id(), None);
    assert!(!format!("{r:?}").contains("CANARY-reauth-password-71c2"));
    let g: ReauthorizeAccountRequest =
        serde_json::from_value(json!({ "provider": "gmail", "authorizationId": "auth-9" }))
            .unwrap();
    assert_eq!(g.authorization_id(), Some("auth-9"));
}
