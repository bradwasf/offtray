//! Re-authorising an account in place: new credentials for the same
//! mailbox, checked before anything changes, stored in the secret store as
//! account creation stores them, with every local row kept (messages,
//! pins, drafts, name and colour) and the sync worker resuming. A grant for
//! another mailbox, a wrong password, the wrong provider kind or an unknown
//! account change nothing.
#![allow(
    // Test code: panics are the failure mechanism, and test data is verbose.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names
)]

mod common;

use std::sync::Arc;

use common::*;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::api::{
    ActionType, CreateAccountRequest, CreateDraftRequest, GmailAccountRequest,
    ImapSmtpAccountRequest, ImapSmtpReauthorization, OAuthCallbackQuery, OAuthProvider,
    OAuthReauthorization, ReauthorizeAccountRequest, StartOAuthRequest, UpdateAccountRequest,
    ViewId,
};
use offtray_contracts::capabilities::{MailboxModel, ProviderKind};
use offtray_contracts::domain::{DraftContentPatch, DraftKind, SyncPhase};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::ids::AccountId;
use offtray_contracts::provider::SecretKey;
use offtray_engine::ManualClock;
use offtray_provider_mock::{DatasetSpec, FailureRule, Operation, Persona};
use offtray_security::secret_store::SecretStore;

fn secret_key(id: &AccountId) -> String {
    format!("account/{}/credentials", id.as_str().to_ascii_lowercase())
}

/// Starts an OAuth flow with the fake and completes it; returns its id.
async fn authorize(h: &Harness, oauth: &FakeOAuth) -> String {
    let auth = h
        .engine
        .start_oauth(
            StartOAuthRequest {
                provider: OAuthProvider::Gmail,
                client_id: "client-id-1234.apps.example.test".to_owned(),
                client_secret: None,
                tenant: None,
            },
            "http://127.0.0.1:47123/api/v1/oauth/callback".to_owned(),
        )
        .await
        .unwrap();
    let n = *oauth.begun.lock().unwrap();
    assert!(
        h.engine
            .complete_oauth(OAuthCallbackQuery {
                state: Some(format!("state-{n}-unguessable")),
                code: Some("good-code".to_owned()),
                error: None,
            })
            .await
    );
    auth.authorization_id
}

fn gmail(authorization_id: &str) -> ReauthorizeAccountRequest {
    ReauthorizeAccountRequest::Gmail(OAuthReauthorization {
        authorization_id: authorization_id.to_owned(),
    })
}

fn password(password: &str) -> ReauthorizeAccountRequest {
    ReauthorizeAccountRequest::ImapSmtp(ImapSmtpReauthorization {
        password: password.to_owned(),
        smtp_username: None,
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_account_restored_without_credentials_is_reauthorized_in_place() {
    let clock = ManualClock::new(T0);
    let factory = TestFactory::of_kind(
        clock.clone(),
        ProviderKind::Gmail,
        Some(FakeOAuth::default()),
    );
    let oauth = factory.oauth.as_ref().unwrap();
    let mut h = Harness::with_extra(
        clock.clone(),
        options(&clock),
        TestFactory::new(clock),
        vec![Arc::clone(&factory)],
    )
    .await;
    h.start().await;
    let server = factory.server(
        "g",
        DatasetSpec::Demo(Persona::Personal),
        MailboxModel::Labels,
    );
    let first = authorize(&h, oauth).await;
    let account = h
        .engine
        .create_account(CreateAccountRequest::Gmail(GmailAccountRequest {
            authorization_id: first,
            display_name: None,
        }))
        .await
        .unwrap();
    let id = account.id.clone();
    h.synced(&id, &server).await;

    // App-local data the owner would lose by removing and re-adding.
    let conv = h.conversations(ViewId::Inbox, Some(&id)).await[0]
        .id
        .clone();
    h.action(ActionType::Pin, std::slice::from_ref(&conv)).await;
    let draft = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::New,
            in_reply_to_message_id: None,
            content: Some(DraftContentPatch {
                to: Some(vec![addr("x@example.org")]),
                subject: Some("Keep me".to_owned()),
                ..DraftContentPatch::default()
            }),
        })
        .await
        .unwrap();
    h.engine
        .update_account(
            &id,
            UpdateAccountRequest {
                display_name: Some("Personal mail".to_owned()),
                color_index: Some(6),
                paused: None,
            },
        )
        .await
        .unwrap();
    h.synced(&id, &server).await;
    let held = h.account(&id).await.sync.coverage.message_count;
    assert!(held > 0);

    // A restore: the database comes back, the provider credentials do not.
    let key = secret_key(&id);
    h.secrets
        .delete(&SecretKey::new(&key).unwrap())
        .await
        .unwrap();
    h.restart().await;
    h.start().await;
    eventually("the account asks to sign in again", || async {
        h.phase(&id).await == SyncPhase::AuthRequired
    })
    .await;
    assert_eq!(
        h.account(&id).await.sync.error_category,
        Some(ErrorCategory::Auth)
    );

    // A grant for another mailbox is refused and dropped; nothing changes.
    *oauth.email.lock().unwrap() = Some("someone.else@example.org".to_owned());
    let other = authorize(&h, oauth).await;
    let e = h
        .engine
        .reauthorize_account(&id, gmail(&other))
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict, "{e:?}");
    assert!(!e.message.contains("someone.else"), "{}", e.message);
    assert!(h.secrets.value(&key).await.is_none(), "secret written");
    assert_eq!(h.phase(&id).await, SyncPhase::AuthRequired);
    assert_eq!(
        h.engine.oauth_authorization(&other).await.unwrap_err().code,
        ApiErrorCode::NotFound,
        "the other mailbox's grant is kept"
    );

    // The wrong kind of credentials, an unknown grant, an unknown account.
    let e = h
        .engine
        .reauthorize_account(&id, password(IMAP_PASSWORD_NEW))
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::ValidationFailed);
    let e = h
        .engine
        .reauthorize_account(&id, gmail("auth-unknown"))
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::NotFound);
    let nobody: AccountId =
        serde_json::from_value(serde_json::json!("01JK3V7Q9ZACCT000000000099")).unwrap();
    *oauth.email.lock().unwrap() = None;
    let unused = authorize(&h, oauth).await;
    let e = h
        .engine
        .reauthorize_account(&nobody, gmail(&unused))
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::NotFound);

    // The account's own mailbox: credentials stored, error cleared, sync
    // resumes, and everything local is still there under the same id.
    let renewed = h
        .engine
        .reauthorize_account(&id, gmail(&unused))
        .await
        .unwrap();
    assert_eq!(renewed.id, id);
    assert_ne!(renewed.sync.phase, SyncPhase::AuthRequired);
    assert_eq!(renewed.sync.error_category, None);
    assert_eq!(renewed.sync.error_message, None);
    assert_eq!(renewed.display_name, "Personal mail");
    assert_eq!(renewed.color_index, 6);
    let secret = h.secrets.value(&key).await.unwrap();
    assert!(secret.contains("synthetic-refresh-token-"), "{secret}");
    let a = id.clone();
    let record = h
        .store
        .read(move |rx| rx.accounts().get(&a))
        .await
        .unwrap()
        .unwrap();
    assert!(
        !record
            .config
            .to_string()
            .contains("synthetic-refresh-token")
    );
    assert_eq!(
        h.engine
            .oauth_authorization(&unused)
            .await
            .unwrap_err()
            .code,
        ApiErrorCode::NotFound,
        "single use"
    );

    let new_key = server
        .deliver_text(&addr("a@example.org"), "After re-authorisation", "x")
        .unwrap();
    h.synced(&id, &server).await;
    assert!(h.message_by_key(&id, &new_key).await.is_some());
    assert!(
        h.conversations(ViewId::Pinned, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv),
        "pin lost"
    );
    let d = draft.id.clone();
    assert!(
        h.store
            .read(move |rx| rx.drafts().get(&d, None))
            .await
            .unwrap()
            .is_some(),
        "draft lost"
    );
    assert!(h.account(&id).await.sync.coverage.message_count > held);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_wrong_password_changes_nothing_and_the_right_one_resumes_sync() {
    let clock = ManualClock::new(T0);
    let factory = TestFactory::of_kind(clock.clone(), ProviderKind::ImapSmtp, None);
    let h = Harness::with_extra(
        clock.clone(),
        options(&clock),
        TestFactory::new(clock),
        vec![Arc::clone(&factory)],
    )
    .await;
    h.start().await;
    let server = factory.server("i", DatasetSpec::Demo(Persona::Work), MailboxModel::Folders);
    let request: ImapSmtpAccountRequest = serde_json::from_value(serde_json::json!({
        "presetId": null,
        "displayName": "Work",
        "emailAddress": server.owner().address,
        "settings": {
            "imap": { "host": "imap.example.test", "port": 993, "security": "tls" },
            "smtp": { "host": "smtp.example.test", "port": 465, "security": "tls" },
            "auth": { "type": "password", "username": "work", "password": IMAP_PASSWORD },
        },
    }))
    .unwrap();
    let id = h
        .engine
        .create_account(CreateAccountRequest::ImapSmtp(request))
        .await
        .unwrap()
        .id;
    h.synced(&id, &server).await;
    let key = secret_key(&id);
    let a = id.clone();
    let config_before = h
        .store
        .read(move |rx| rx.accounts().get(&a))
        .await
        .unwrap()
        .unwrap()
        .config;

    // The password changed at the provider: sync stops and asks.
    server.failures().inject(FailureRule {
        times: None,
        ..FailureRule::new(Operation::Sync, ErrorCategory::Auth)
    });
    h.engine.request_sync(&id).await.unwrap();
    eventually("auth required", || async {
        h.phase(&id).await == SyncPhase::AuthRequired
    })
    .await;

    let e = h
        .engine
        .reauthorize_account(&id, password("synthetic-wrong-pass"))
        .await
        .unwrap_err();
    assert_eq!(e.code, ApiErrorCode::ProviderError);
    assert!(!e.message.contains("synthetic-wrong-pass"));
    assert!(h.secrets.value(&key).await.unwrap().contains(IMAP_PASSWORD));
    assert_eq!(h.phase(&id).await, SyncPhase::AuthRequired);
    let a = id.clone();
    let config_after = h
        .store
        .read(move |rx| rx.accounts().get(&a))
        .await
        .unwrap()
        .unwrap()
        .config;
    assert_eq!(config_before, config_after);

    // The provider accepts the new password; the worker picks it up.
    server.failures().clear();
    let renewed = h
        .engine
        .reauthorize_account(&id, password(IMAP_PASSWORD_NEW))
        .await
        .unwrap();
    assert_eq!(renewed.sync.phase, SyncPhase::Incremental);
    assert_eq!(renewed.sync.error_category, None);
    let secret = h.secrets.value(&key).await.unwrap();
    assert!(secret.contains(IMAP_PASSWORD_NEW) && !secret.contains(IMAP_PASSWORD));
    let new_key = server
        .deliver_text(&addr("b@example.org"), "With the new password", "y")
        .unwrap();
    h.synced(&id, &server).await;
    assert!(h.message_by_key(&id, &new_key).await.is_some());

    // A paused account stays paused; its error state is cleared all the same.
    h.engine
        .update_account(
            &id,
            UpdateAccountRequest {
                paused: Some(true),
                ..UpdateAccountRequest::default()
            },
        )
        .await
        .unwrap();
    eventually("paused", || async {
        h.phase(&id).await == SyncPhase::Paused
    })
    .await;
    let renewed = h
        .engine
        .reauthorize_account(&id, password(IMAP_PASSWORD_NEW))
        .await
        .unwrap();
    assert_eq!(renewed.sync.phase, SyncPhase::Paused);
    assert_eq!(renewed.sync.error_category, None);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn demo_accounts_have_nothing_to_renew() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    for request in [password(IMAP_PASSWORD_NEW), gmail("auth-1")] {
        let e = h
            .engine
            .reauthorize_account(&id, request)
            .await
            .unwrap_err();
        assert_eq!(e.code, ApiErrorCode::ValidationFailed, "{e:?}");
    }
    assert_eq!(
        h.factory
            .reauthorizations
            .load(std::sync::atomic::Ordering::SeqCst),
        0
    );
    h.engine.stop().await;
}
