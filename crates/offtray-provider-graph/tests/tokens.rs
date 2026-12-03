//! Access-token handling: refresh before expiry and after a 401, single
//! flight, rotation persisted, `invalid_grant` latched without loops, and
//! the tenant and scopes of every token request.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{CancellationToken, ProviderAdapter};
use offtray_testkit_graph::{Fault, FaultAction, FaultMatch, Route, TokenBehaviour};

#[tokio::test]
async fn refreshes_before_expiry_and_persists() {
    let fake = common::fake().await;
    let tokens = fake.issue_tokens(common::CLIENT_ID);
    // Expires within the refresh margin (5 minutes).
    let creds = common::credentials(&tokens, 60_000);
    let a = common::account_with(&fake, common::runtime(&fake), Some(creds));
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    assert_eq!(fake.refresh_requests(), 1);
    let saved = a.sink.last().unwrap();
    assert_ne!(
        saved.access_token.as_deref(),
        Some(tokens.access_token.as_str())
    );
    // Microsoft rotates refresh tokens; the new one is stored.
    assert_ne!(saved.refresh_token, tokens.refresh_token);
    // Every token request went to the account's tenant and asked for the
    // same minimal scopes.
    assert_eq!(fake.token_tenants(), vec!["common".to_owned()]);
    assert_eq!(
        fake.token_scopes(),
        vec![Some(
            "offline_access https://graph.microsoft.com/Mail.ReadWrite https://graph.microsoft.com/Mail.Send https://graph.microsoft.com/User.Read"
                .to_owned()
        )]
    );
    a.clock.advance(Duration::from_secs(3_600));
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(fake.refresh_requests(), 2);
    assert_eq!(a.sink.count(), 2);
}

#[tokio::test]
async fn a_401_refreshes_once_and_concurrent_callers_share_it() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.expire_access_tokens();
    let mut tasks = Vec::new();
    for _ in 0..10 {
        let adapter = Arc::clone(&a.adapter);
        tasks.push(tokio::spawn(async move {
            adapter.list_mailboxes(&CancellationToken::new()).await
        }));
    }
    for t in tasks {
        t.await.unwrap().unwrap();
    }
    assert_eq!(fake.refresh_requests(), 1, "single flight");
    assert_eq!(a.sink.count(), 1);
}

#[tokio::test]
async fn rotated_refresh_tokens_keep_working() {
    let fake = common::fake().await;
    fake.set_token_behaviour(TokenBehaviour {
        rotate_refresh_token: true,
        ..TokenBehaviour::default()
    });
    let a = common::connected(&fake).await;
    let old = a.tokens.refresh_token.clone();
    fake.expire_access_tokens();
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    let saved = a.sink.last().unwrap();
    assert_ne!(saved.refresh_token, old);
    assert!(fake.refresh_token_live(&saved.refresh_token));
    fake.expire_access_tokens();
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(fake.refresh_requests(), 2);
}

#[tokio::test]
async fn persistence_failure_is_retried_later() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    a.sink.fail.store(true, Ordering::SeqCst);
    fake.expire_access_tokens();
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(a.sink.count(), 0);
    a.sink.fail.store(false, Ordering::SeqCst);
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(a.sink.count(), 1);
    assert_eq!(fake.refresh_requests(), 1);
}

#[tokio::test]
async fn invalid_grant_is_auth_and_never_loops() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.revoke_all_tokens();
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert!(
        e.diagnostic
            .as_deref()
            .is_some_and(|d| d.contains("invalid_grant"))
    );
    assert_eq!(fake.refresh_requests(), 1);
    let before = fake.requests().len();
    for _ in 0..5 {
        let e = a
            .adapter
            .list_mailboxes(&CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.category, ErrorCategory::Auth);
    }
    assert_eq!(fake.refresh_requests(), 1, "no refresh after invalid_grant");
    assert_eq!(
        fake.requests().len(),
        before,
        "no request at all after invalid_grant"
    );
    let e = a
        .adapter
        .connect(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
}

#[tokio::test]
async fn persistent_401_after_refresh_is_auth_after_one_retry() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.inject(Fault::new(
        FaultMatch::route(Route::FoldersDelta),
        FaultAction::GraphError {
            status: 401,
            code: "InvalidAuthenticationToken".to_owned(),
            message: "Access token is empty.".to_owned(),
            retry_after: None,
        },
    ));
    fake.clear_requests();
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    let listings = fake
        .requests()
        .iter()
        .filter(|r| r.route == Route::FoldersDelta)
        .count();
    assert_eq!(listings, 2, "one retry after one refresh");
    assert_eq!(fake.refresh_requests(), 1);
}

#[tokio::test]
async fn consent_revoked_by_an_administrator_is_auth_and_latched() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.inject(Fault::new(
        FaultMatch::route(Route::Token),
        FaultAction::oauth_error(400, "invalid_grant", 65_001),
    ));
    fake.expire_access_tokens();
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert!(e.message.contains("consent"), "{}", e.message);
    let n = fake.requests().len();
    assert!(
        a.adapter
            .list_mailboxes(&CancellationToken::new())
            .await
            .is_err()
    );
    assert_eq!(fake.requests().len(), n);
}

#[tokio::test]
async fn token_endpoint_outage_is_transient_and_retried_on_the_next_call() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::Token),
            FaultAction::server_error(503),
        )
        .once(),
    );
    fake.expire_access_tokens();
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
    a.adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap();
}

#[tokio::test]
async fn a_refresh_without_mail_scopes_is_auth() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    fake.set_token_behaviour(TokenBehaviour {
        granted_scope: Some("https://graph.microsoft.com/User.Read".to_owned()),
        ..TokenBehaviour::default()
    });
    fake.expire_access_tokens();
    let e = a
        .adapter
        .list_mailboxes(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_eq!(e.diagnostic.as_deref(), Some("oauth:scope-missing"));
}

#[tokio::test]
async fn connect_refuses_a_different_mailbox() {
    let fake = common::fake().await;
    let a = common::account_for(
        &fake,
        common::runtime(&fake),
        None,
        "someone-else@mailbox.example",
    );
    let e = a
        .adapter
        .connect(&CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_eq!(e.diagnostic.as_deref(), Some("profile:address-mismatch"));
}
