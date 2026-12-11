//! Accounts and lifecycle: creation leaves nothing behind on failure,
//! duplicates, pause/resume, removal purges everything (secrets included)
//! and leaves other accounts intact, OAuth with a fake factory, events
//! carry no content, start/stop.
#![allow(
    // Test code: panics are the failure mechanism, and test data is verbose.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::assert_is_empty,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]

mod common;

use std::time::Duration;

use common::*;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::api::{
    ActionType, CreateAccountRequest, CreateDraftRequest, GmailAccountRequest, MockAccountRequest,
    MockDataset, OAuthCallbackQuery, OAuthProvider, OAuthStatus, SendDraftRequest,
    StartOAuthRequest, UpdateAccountRequest, ViewId,
};
use offtray_contracts::capabilities::{MailboxModel, ProviderKind};
use offtray_contracts::domain::{DraftContentPatch, DraftKind, SyncPhase};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::microsoft::MicrosoftTenant;
use offtray_contracts::provider::ProviderMessageFlags;
use offtray_engine::{DraftAttachmentUpload, ManualClock};
use offtray_provider_mock::{DatasetSpec, DeliverOptions, FailureRule, Operation, Persona};

fn mock_request() -> CreateAccountRequest {
    CreateAccountRequest::Mock(MockAccountRequest {
        display_name: None,
        dataset: MockDataset::Demo,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_creation_leaves_nothing_behind() {
    let h = Harness::new().await;
    h.start().await;
    let server = h.factory.server(
        "broken",
        DatasetSpec::Demo(Persona::Personal),
        MailboxModel::Labels,
    );
    server.failures().inject(FailureRule::new(
        Operation::ListMailboxes,
        ErrorCategory::Permanent,
    ));
    let e = h.engine.create_account(mock_request()).await.unwrap_err();
    assert_eq!(e.code, ApiErrorCode::ProviderError);
    assert!(h.engine.list_accounts().await.unwrap().is_empty());
    assert!(h.secrets.keys().is_empty(), "credentials left behind");
    let usage = h.store.read(|rx| rx.blobs().usage(None)).await.unwrap();
    assert_eq!(usage.count, 0);
    // Duplicates are refused.
    let (_, _) = h.labels().await;
    h.factory.server(
        "again",
        DatasetSpec::Demo(Persona::Personal),
        MailboxModel::Labels,
    );
    let e = h.engine.create_account(mock_request()).await.unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict);
    assert_eq!(h.engine.list_accounts().await.unwrap().len(), 1);
    assert_eq!(h.secrets.keys().len(), 1);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pause_update_and_resume() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let acct = h
        .engine
        .update_account(
            &id,
            UpdateAccountRequest {
                display_name: Some("Personal mail".to_owned()),
                color_index: Some(5),
                paused: Some(true),
            },
        )
        .await
        .unwrap();
    assert_eq!(acct.display_name, "Personal mail");
    assert_eq!(acct.color_index, 5);
    eventually("paused", || async {
        h.phase(&id).await == SyncPhase::Paused
    })
    .await;
    let key = server
        .deliver_text(&addr("a@example.org"), "While paused", "x")
        .unwrap();
    h.advance(Duration::from_hours(1), Duration::from_mins(10))
        .await;
    assert!(h.message_by_key(&id, &key).await.is_none());
    h.engine
        .update_account(
            &id,
            UpdateAccountRequest {
                paused: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    h.synced(&id, &server).await;
    let status = h.engine.status().await.unwrap();
    assert_eq!(status.accounts.len(), 1);
    assert_eq!(status.accounts[0].phase, "idle");
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn removal_purges_everything_and_leaves_the_other_account() {
    let h = Harness::new().await;
    h.start().await;
    let (a, sa) = h.labels().await;
    let (b, sb) = h.folders().await;
    h.synced(&a, &sa).await;
    h.synced(&b, &sb).await;
    // Local data of every kind for a: bodies and blobs, a draft with an
    // attachment, app-local metadata, a pending send.
    let conv = h.conversations(ViewId::Inbox, Some(&a)).await[0].id.clone();
    let msg = h.states(&conv).await[0].id.clone();
    h.engine.message_body(&msg, false).await.unwrap();
    h.action(ActionType::Pin, std::slice::from_ref(&conv)).await;
    let draft = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: a.clone(),
            kind: DraftKind::New,
            in_reply_to_message_id: None,
            content: Some(DraftContentPatch {
                to: Some(vec![addr("x@example.org")]),
                subject: Some("Purge me".to_owned()),
                ..DraftContentPatch::default()
            }),
        })
        .await
        .unwrap();
    let draft = h
        .engine
        .add_draft_attachment(
            &draft.id,
            DraftAttachmentUpload {
                filename: "notes.txt".to_owned(),
                mime_type: "text/plain".to_owned(),
                content: bytes::Bytes::from_static(b"synthetic notes"),
            },
        )
        .await
        .unwrap();
    h.engine
        .send_draft(
            &draft.id,
            SendDraftRequest {
                idempotency_key: op("purge-send"),
                expected_revision: draft.revision,
                send_at: Some(T0.checked_add(Duration::from_hours(5)).unwrap()),
            },
        )
        .await
        .unwrap();
    let provider_count = sa.all_messages().len();
    let a_secret = format!("account/{}/credentials", a.as_str().to_ascii_lowercase());
    assert!(h.secrets.value(&a_secret).await.is_some());
    let a2 = a.clone();
    assert!(
        h.store
            .read(move |rx| rx.blobs().usage(Some(&a2)))
            .await
            .unwrap()
            .count
            > 0
    );

    h.engine.remove_account(&a).await.unwrap();
    assert!(
        h.secrets.value(&a_secret).await.is_none(),
        "secret not deleted"
    );
    let a2 = a.clone();
    let (exists, blobs, outbox, convs) = h
        .store
        .read(move |rx| {
            Ok::<_, offtray_storage::StorageError>((
                rx.accounts().exists(&a2)?,
                rx.blobs().usage(Some(&a2))?.count,
                rx.outbox().list(Some(&a2), true)?.len(),
                rx.conversations().get(&conv, None)?.is_some(),
            ))
        })
        .await
        .unwrap();
    assert!(!exists && blobs == 0 && outbox == 0 && !convs);
    assert_eq!(
        h.engine.remove_account(&a).await.unwrap_err().code,
        ApiErrorCode::NotFound
    );
    // The provider's mail is untouched; the other account carries on.
    assert_eq!(sa.all_messages().len(), provider_count);
    assert_eq!(h.engine.list_accounts().await.unwrap().len(), 1);
    sb.deliver_text(&addr("y@example.org"), "After removal", "y")
        .unwrap();
    h.synced(&b, &sb).await;
    h.advance(Duration::from_hours(6), Duration::from_mins(30))
        .await;
    assert!(sa.sent_log().is_empty());
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oauth_with_a_bring_your_own_client() {
    let clock = ManualClock::new(T0);
    let gmail = TestFactory::of_kind(
        clock.clone(),
        ProviderKind::Gmail,
        Some(FakeOAuth::default()),
    );
    let h = Harness::with_extra(
        clock.clone(),
        options(&clock),
        TestFactory::new(clock),
        vec![gmail.clone()],
    )
    .await;
    h.start().await;
    let redirect = "http://127.0.0.1:47123/api/v1/oauth/callback".to_owned();
    let start = |secret: &str| StartOAuthRequest {
        provider: OAuthProvider::Gmail,
        client_id: "client-id-1234.apps.example.test".to_owned(),
        client_secret: Some(secret.to_owned()),
        tenant: None,
    };
    let auth = h
        .engine
        .start_oauth(start("synthetic-client-secret"), redirect.clone())
        .await
        .unwrap();
    assert_eq!(auth.status, OAuthStatus::Pending);
    assert!(auth.authorization_url.is_some());
    assert_eq!(auth.redirect_uri, redirect);
    let state = "state-1-unguessable".to_owned();
    // A wrong state is refused and does not consume the real one.
    assert!(
        !h.engine
            .complete_oauth(OAuthCallbackQuery {
                state: Some("state-guess".to_owned()),
                code: Some("good-code".to_owned()),
                error: None,
            })
            .await
    );
    assert!(
        h.engine
            .complete_oauth(OAuthCallbackQuery {
                state: Some(state.clone()),
                code: Some("good-code".to_owned()),
                error: None,
            })
            .await
    );
    // Single use.
    assert!(
        !h.engine
            .complete_oauth(OAuthCallbackQuery {
                state: Some(state),
                code: Some("good-code".to_owned()),
                error: None,
            })
            .await
    );
    let done = h
        .engine
        .oauth_authorization(&auth.authorization_id)
        .await
        .unwrap();
    assert_eq!(done.status, OAuthStatus::Complete);
    assert_eq!(
        done.email_address.as_deref(),
        Some("nora.castellan@example.com")
    );
    assert!(done.authorization_url.is_none());
    gmail.server(
        "g",
        DatasetSpec::Demo(Persona::Personal),
        MailboxModel::Labels,
    );
    let account = h
        .engine
        .create_account(CreateAccountRequest::Gmail(GmailAccountRequest {
            authorization_id: auth.authorization_id.clone(),
            display_name: None,
        }))
        .await
        .unwrap();
    assert_eq!(account.provider, ProviderKind::Gmail);
    // The client secret went to the secret store, never the database.
    let key = format!(
        "account/{}/credentials",
        account.id.as_str().to_ascii_lowercase()
    );
    let secret = h.secrets.value(&key).await.unwrap();
    assert!(secret.contains("synthetic-client-secret"));
    let id = account.id.clone();
    let record = h
        .store
        .read(move |rx| rx.accounts().get(&id))
        .await
        .unwrap()
        .unwrap();
    assert!(
        !record
            .config
            .to_string()
            .contains("synthetic-client-secret")
    );
    // The authorization is consumed.
    assert_eq!(
        h.engine
            .oauth_authorization(&auth.authorization_id)
            .await
            .unwrap_err()
            .code,
        ApiErrorCode::NotFound
    );
    // Denied, expired and bounded.
    let denied = h
        .engine
        .start_oauth(start("s2"), redirect.clone())
        .await
        .unwrap();
    assert!(
        !h.engine
            .complete_oauth(OAuthCallbackQuery {
                state: Some("state-2-unguessable".to_owned()),
                code: None,
                error: Some("access_denied".to_owned()),
            })
            .await
    );
    assert_eq!(
        h.engine
            .oauth_authorization(&denied.authorization_id)
            .await
            .unwrap()
            .status,
        OAuthStatus::Denied
    );
    let late = h
        .engine
        .start_oauth(start("s3"), redirect.clone())
        .await
        .unwrap();
    h.clock.advance(Duration::from_mins(11));
    assert_eq!(
        h.engine
            .oauth_authorization(&late.authorization_id)
            .await
            .unwrap()
            .status,
        OAuthStatus::Expired
    );
    assert!(
        !h.engine
            .complete_oauth(OAuthCallbackQuery {
                state: Some("state-3-unguessable".to_owned()),
                code: Some("good-code".to_owned()),
                error: None,
            })
            .await
    );
    let mut ids = Vec::new();
    for _ in 0..20 {
        ids.push(
            h.engine
                .start_oauth(start("s4"), redirect.clone())
                .await
                .unwrap()
                .authorization_id,
        );
    }
    assert!(
        h.engine.oauth_authorization(&ids[0]).await.is_err(),
        "pending map unbounded"
    );
    assert!(h.engine.oauth_authorization(&ids[19]).await.is_ok());
    // A provider without OAuth.
    let catalog = h.engine.provider_catalog();
    assert!(!catalog.presets.is_empty());
    let e = h
        .engine
        .test_imap_smtp(
            serde_json::from_value(serde_json::json!({
                "imap": {"host": "imap.example.test", "port": 993, "security": "tls"},
                "smtp": {"host": "smtp.example.test", "port": 465, "security": "tls"},
                "auth": {"type": "password", "username": "nora", "password": "synthetic"}
            }))
            .unwrap(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Unsupported);
    h.engine.stop().await;
}

/// Review G-05: a tenant sent with a Gmail sign-in never reaches the Gmail
/// flow; only Microsoft has tenants.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tenant_on_a_gmail_sign_in_is_dropped() {
    let clock = ManualClock::new(T0);
    let gmail = TestFactory::of_kind(
        clock.clone(),
        ProviderKind::Gmail,
        Some(FakeOAuth::default()),
    );
    let h = Harness::with_extra(
        clock.clone(),
        options(&clock),
        TestFactory::new(clock),
        vec![gmail.clone()],
    )
    .await;
    h.start().await;
    let request = StartOAuthRequest {
        provider: OAuthProvider::Gmail,
        client_id: "client-id-1234.apps.example.test".to_owned(),
        client_secret: Some("synthetic-client-secret".to_owned()),
        tenant: Some(MicrosoftTenant::new("contoso.example").unwrap()),
    };
    h.engine
        .start_oauth(
            request,
            "http://127.0.0.1:47123/api/v1/oauth/callback".to_owned(),
        )
        .await
        .unwrap();
    let oauth = gmail.oauth.as_ref().unwrap();
    assert_eq!(*oauth.tenants.lock().unwrap(), vec![None]);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn events_carry_no_mail_content() {
    let h = Harness::new().await;
    h.start().await;
    let mut events = h.engine.subscribe();
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let canary_subject = "CANARYSUBJECT7341";
    let canary_body = "CANARYBODY9921";
    let canary_sender = "canary-sender-55@example.org";
    let raw = offtray_testkit::mail::compose(&offtray_testkit::mail::Compose {
        message_id: "<canary-1@example.org>",
        date_ms: T0.as_millis(),
        from: &addr(canary_sender),
        to: &[server.owner()],
        subject: canary_subject,
        text: canary_body,
        in_reply_to: None,
        references: &[],
    });
    server
        .deliver(
            raw.into(),
            &DeliverOptions {
                flags: ProviderMessageFlags::default(),
                ..DeliverOptions::default()
            },
        )
        .unwrap();
    h.synced(&id, &server).await;
    wait_event(&mut events, |e| {
        matches!(e, offtray_contracts::events::ServerEvent::NewMail { .. })
    })
    .await;
    let conv = h
        .conversations(ViewId::Inbox, Some(&id))
        .await
        .into_iter()
        .find(|c| c.subject == canary_subject)
        .unwrap();
    h.action(ActionType::Done, std::slice::from_ref(&conv.id))
        .await;
    let draft = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::Reply,
            in_reply_to_message_id: Some(h.states(&conv.id).await[0].id.clone()),
            content: None,
        })
        .await
        .unwrap();
    let item = h
        .engine
        .send_draft(
            &draft.id,
            SendDraftRequest {
                idempotency_key: op("canary-send"),
                expected_revision: draft.revision,
                send_at: None,
            },
        )
        .await
        .unwrap();
    h.advance(Duration::from_secs(15), Duration::from_secs(1))
        .await;
    eventually("sent", || async {
        h.engine
            .list_outbox()
            .await
            .unwrap()
            .iter()
            .all(|i| i.id != item.id)
    })
    .await;
    h.mutations_settled(&id).await;
    h.synced(&id, &server).await;
    settle().await;
    let all = drain(&mut events);
    assert!(all.len() > 3);
    let json = serde_json::to_string(&all).unwrap();
    for canary in [canary_subject, canary_body, canary_sender, "nora.castellan"] {
        assert!(!json.contains(canary), "event carried {canary}");
    }
    assert!(
        all.iter()
            .any(|e| matches!(e, offtray_contracts::events::ServerEvent::Outbox { .. }))
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_is_idempotent_and_a_new_engine_resumes_on_the_same_store() {
    let mut h = Harness::new().await;
    h.start().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    h.engine.stop().await;
    h.engine.stop().await;
    // Nothing keeps running: no timer armed, no worker waiting on the provider.
    settle().await;
    assert_eq!(h.clock.pending_timers(), 0);
    let key = server
        .deliver_text(&addr("a@example.org"), "While stopped", "x")
        .unwrap();
    settle().await;
    assert!(h.message_by_key(&id, &key).await.is_none());
    h.restart().await;
    h.start().await;
    h.synced(&id, &server).await;
    assert!(h.message_by_key(&id, &key).await.is_some());
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rotated_credentials_go_back_to_the_secret_store() {
    let h = Harness::new().await;
    h.start().await;
    h.factory
        .rotate
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let key = format!("account/{}/credentials", id.as_str().to_ascii_lowercase());
    let value = h.secrets.value(&key).await.unwrap();
    assert!(value.contains("rotated-synthetic"));
    let a = id.clone();
    let record = h
        .store
        .read(move |rx| rx.accounts().get(&a))
        .await
        .unwrap()
        .unwrap();
    assert!(!record.config.to_string().contains("rotated-synthetic"));
    h.engine.stop().await;
}
