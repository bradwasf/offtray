//! OAuth flow, factory setup and adapter creation against the fake.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use offtray_contracts::ErrorCategory;
use offtray_contracts::api::{CreateAccountRequest, GmailAccountRequest};
use offtray_contracts::capabilities::{AuthMethod, ProviderKind, SupportStatus};
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, OAuthBeginRequest, ProviderFactory, ProviderSetupContext,
    SecretJson, SystemClock,
};
use offtray_contracts::validate::Validate;
use offtray_provider_gmail::{
    GMAIL_MODIFY_SCOPE, GmailAuthorization, GmailProviderFactory, pkce_challenge,
};
use offtray_testkit_gmail::{Fault, FaultAction, FaultMatch, Route, TokenBehaviour};

use common::{CLIENT_ID, CLIENT_SECRET, OWNER};

const LOOPBACK: &str = "http://127.0.0.1:47011/api/v1/oauth/callback";

fn begin_request(redirect: &str) -> OAuthBeginRequest {
    OAuthBeginRequest {
        client_id: CLIENT_ID.to_owned(),
        client_secret: Some(CLIENT_SECRET.to_owned()),
        redirect_uri: redirect.to_owned(),
        tenant: None,
    }
}

fn query(url: &str) -> HashMap<String, String> {
    let q = url.split_once('?').map_or_default(|x| x.1);
    form_urlencoded::parse(q.as_bytes()).into_owned().collect()
}

#[tokio::test]
async fn begin_builds_a_pkce_url_with_minimal_scope_and_no_secret() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();
    let begin = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let url = &begin.authorization_url;
    assert!(
        url.starts_with(&format!("http://{}/o/oauth2/v2/auth?", fake.addr())),
        "{url}"
    );
    let q = query(url);
    assert_eq!(q["client_id"], CLIENT_ID);
    assert_eq!(q["redirect_uri"], LOOPBACK);
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["scope"], GMAIL_MODIFY_SCOPE);
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["access_type"], "offline");
    assert_eq!(q["state"], begin.state);
    assert!(
        !q.contains_key("prompt"),
        "a desktop client needs no prompt=consent"
    );
    assert!(
        !url.contains(CLIENT_SECRET),
        "the client secret must not be in the URL"
    );
    assert!(
        !url.contains("mail.google.com"),
        "the full-access scope is never requested"
    );
    // PKCE: the challenge is S256 of the verifier kept in `pending`.
    let pending = begin.pending.expose();
    let verifier = pending["codeVerifier"].as_str().unwrap();
    assert!((43..=128).contains(&verifier.len()));
    assert!(
        verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    );
    assert_eq!(q["code_challenge"], pkce_challenge(verifier));
    assert_ne!(verifier, begin.state);
    // 256-bit state: 43 base64url characters.
    assert_eq!(begin.state.len(), 43);
    // Debug output is redacted.
    let dbg = format!("{begin:?}");
    assert!(!dbg.contains(&begin.state) && !dbg.contains(verifier) && !dbg.contains(CLIENT_SECRET));
}

#[tokio::test]
async fn state_and_verifier_are_unique() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();
    let mut states = BTreeSet::new();
    let mut verifiers = BTreeSet::new();
    for _ in 0..200 {
        let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
        assert!(states.insert(b.state.clone()));
        assert!(
            verifiers.insert(
                b.pending.expose()["codeVerifier"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            )
        );
    }
}

#[tokio::test]
async fn https_redirect_asks_for_consent_and_bad_redirects_are_refused() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();
    let b = flow
        .begin(&begin_request(
            "https://mail.example.test/api/v1/oauth/callback",
        ))
        .unwrap();
    assert_eq!(query(&b.authorization_url)["prompt"], "consent");
    for bad in [
        "http://localhost:47011/cb",
        "http://127.0.0.1/cb",
        "http://192.0.2.10:47011/cb",
        "http://mail.example.test/cb",
        "https://192.0.2.10/cb",
        "https://u:p@mail.example.test/cb",
        "https://mail.example.test/cb#x",
        "com.example.offtray:/cb",
        "urn:ietf:wg:oauth:2.0:oob",
    ] {
        let e = flow.begin(&begin_request(bad)).unwrap_err();
        assert_eq!(e.category, ErrorCategory::Permanent, "{bad}");
    }
    let mut bad_client = begin_request(LOOPBACK);
    bad_client.client_id = "short".to_owned();
    assert!(flow.begin(&bad_client).is_err());
    bad_client.client_id = "has space.apps.example.test".to_owned();
    assert!(flow.begin(&bad_client).is_err());
}

#[tokio::test]
async fn complete_exchanges_the_code_and_fetches_the_profile() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();
    let begin = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let consent = fake.consent(&begin.authorization_url).unwrap();
    assert_eq!(consent.state, begin.state);
    let done = flow
        .complete(&begin.pending, &consent.code, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.email_address, OWNER);
    let auth = GmailAuthorization::from_secret(&done.authorization).unwrap();
    assert_eq!(auth.email_address, OWNER);
    assert_eq!(auth.credentials.client_id, CLIENT_ID);
    assert_eq!(
        auth.credentials.client_secret.as_deref(),
        Some(CLIENT_SECRET)
    );
    assert!(fake.refresh_token_live(&auth.credentials.refresh_token));
    assert_eq!(auth.credentials.scopes, vec![GMAIL_MODIFY_SCOPE.to_owned()]);
    assert!(auth.credentials.access_token_expires_at.is_some());
    let log = fake.requests();
    let token = log.iter().find(|r| r.route == Route::Token).unwrap();
    assert!(!token.bearer_present, "no bearer to the token endpoint");
    let profile = log.iter().find(|r| r.route == Route::Profile).unwrap();
    assert!(profile.bearer_present);
    // The code is single use.
    let again = flow
        .complete(&begin.pending, &consent.code, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(again.category, ErrorCategory::Auth);
    assert!(format!("{:?}", done.authorization).contains("redacted"));
}

#[tokio::test]
async fn missing_refresh_token_or_scope_is_refused_and_revoked() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();

    fake.set_token_behaviour(TokenBehaviour {
        omit_refresh_token: true,
        ..TokenBehaviour::default()
    });
    let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&b.authorization_url).unwrap();
    let e = flow
        .complete(&b.pending, &c.code, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent);
    assert!(e.message.contains("refresh token"), "{}", e.message);
    assert_eq!(e.diagnostic.as_deref(), Some("oauth:no-refresh-token"));
    assert!(fake.requests().iter().any(|r| r.route == Route::Revoke));

    fake.set_token_behaviour(TokenBehaviour {
        granted_scope: Some("openid email".to_owned()),
        ..TokenBehaviour::default()
    });
    fake.clear_requests();
    let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&b.authorization_url).unwrap();
    let e = flow
        .complete(&b.pending, &c.code, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.diagnostic.as_deref(), Some("oauth:scope-missing"));
    assert!(e.message.contains("Gmail"));
    assert!(fake.requests().iter().any(|r| r.route == Route::Revoke));
    assert!(!fake.requests().iter().any(|r| r.route == Route::Profile));
}

#[tokio::test]
async fn exchange_failures_are_classified() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let flow = factory.oauth().unwrap();
    let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let cancel = CancellationToken::new();
    // Wrong code.
    let e = flow
        .complete(&b.pending, "fake-code-unknown", &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_eq!(e.diagnostic.as_deref(), Some("oauth:400:invalid_grant"));
    // Code from another flow: the verifier does not match.
    let other = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&other.authorization_url).unwrap();
    let e = flow
        .complete(&b.pending, &c.code, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    // Wrong client secret.
    let mut req = begin_request(LOOPBACK);
    req.client_secret = Some("fake-wrong-secret".to_owned());
    let wrong = flow.begin(&req).unwrap();
    let c = fake.consent(&wrong.authorization_url).unwrap();
    let e = flow
        .complete(&wrong.pending, &c.code, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_eq!(e.diagnostic.as_deref(), Some("oauth:401:invalid_client"));
    // Token endpoint down.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::Token),
            FaultAction::server_error(503),
        )
        .once(),
    );
    let b2 = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&b2.authorization_url).unwrap();
    let e = flow
        .complete(&b2.pending, &c.code, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
    // Garbage pending state and codes.
    assert!(
        flow.complete(&SecretJson::default(), "x", &cancel)
            .await
            .is_err()
    );
    assert!(flow.complete(&b2.pending, "", &cancel).await.is_err());
    assert!(
        flow.complete(&b2.pending, "bad code", &cancel)
            .await
            .is_err()
    );
    // Cancelled.
    let gone = CancellationToken::new();
    gone.cancel();
    assert!(
        flow.complete(&b2.pending, "x", &gone)
            .await
            .unwrap_err()
            .is_cancelled()
    );
}

async fn authorization(
    fake: &offtray_testkit_gmail::FakeGmail,
    factory: &GmailProviderFactory,
) -> SecretJson {
    let flow = factory.oauth().unwrap();
    let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&b.authorization_url).unwrap();
    flow.complete(&b.pending, &c.code, &CancellationToken::new())
        .await
        .unwrap()
        .authorization
}

fn setup_ctx(authorization: Option<SecretJson>) -> ProviderSetupContext {
    ProviderSetupContext {
        cancel: CancellationToken::new(),
        clock: Arc::new(SystemClock),
        authorization,
    }
}

fn gmail_request(name: Option<&str>) -> CreateAccountRequest {
    CreateAccountRequest::Gmail(GmailAccountRequest {
        authorization_id: "auth-1".to_owned(),
        display_name: name.map(str::to_owned),
    })
}

#[tokio::test]
async fn setup_verifies_the_profile_and_splits_config_from_secrets() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let auth = authorization(&fake, &factory).await;
    let setup = factory
        .setup(
            &gmail_request(Some("Work mail")),
            &setup_ctx(Some(auth.clone())),
        )
        .await
        .unwrap();
    assert_eq!(setup.email_address, OWNER);
    assert_eq!(setup.display_name, "Work mail");
    assert_eq!(setup.preset_id.as_deref(), Some("gmail"));
    let config = setup.config.to_string();
    for secret in ["fake-access", "fake-refresh", CLIENT_SECRET, CLIENT_ID] {
        assert!(!config.contains(secret), "config contains {secret}");
    }
    let creds = setup.credentials.expose().to_string();
    assert!(creds.contains("fake-refresh") && creds.contains(CLIENT_SECRET));
    // The adapter built from it connects.
    let ctx = AdapterContext {
        account_alias: "acct-1".to_owned(),
        config: setup.config.clone(),
        credentials: setup.credentials.clone(),
        credential_sink: Arc::new(common::MemorySink::default()),
        state: Arc::new(common::MemoryState::default()),
        clock: Arc::new(SystemClock),
    };
    let adapter = factory.create_adapter(ctx.clone()).unwrap();
    assert_eq!(adapter.kind(), ProviderKind::Gmail);
    adapter.connect(&CancellationToken::new()).await.unwrap();

    // Without an authorization, or with the wrong request type: refused.
    let e = factory
        .setup(&gmail_request(None), &setup_ctx(None))
        .await
        .unwrap_err();
    assert_eq!(e.diagnostic.as_deref(), Some("setup:authorization-missing"));
    let e = factory
        .setup(
            &gmail_request(None),
            &setup_ctx(Some(SecretJson::default())),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent);

    // create_adapter validates both halves.
    let mut bad = ctx.clone();
    bad.config = serde_json::json!({ "version": 1, "emailAddress": "x", "displayName": "" });
    assert_eq!(
        factory.create_adapter(bad).unwrap_err().category,
        ErrorCategory::Permanent
    );
    let mut bad = ctx.clone();
    bad.credentials = SecretJson::new(serde_json::json!({ "version": 1, "clientId": CLIENT_ID }));
    assert_eq!(
        factory.create_adapter(bad).unwrap_err().category,
        ErrorCategory::Auth
    );
    let mut bad = ctx;
    bad.config = serde_json::json!({ "version": 1, "emailAddress": OWNER, "displayName": "", "password": "x" });
    assert!(factory.create_adapter(bad).is_err());
}

#[tokio::test]
async fn setup_refreshes_an_expired_authorization_and_rejects_another_account() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let auth = authorization(&fake, &factory).await;
    let mut parsed = GmailAuthorization::from_secret(&auth).unwrap();
    parsed.credentials.access_token_expires_at = Some(0);
    let before = fake.refresh_requests();
    factory
        .setup(&gmail_request(None), &setup_ctx(Some(parsed.to_secret())))
        .await
        .unwrap();
    assert_eq!(fake.refresh_requests(), before + 1);

    let mut other = GmailAuthorization::from_secret(&auth).unwrap();
    other.email_address = "someone-else@mailbox.example".to_owned();
    let e = factory
        .setup(&gmail_request(None), &setup_ctx(Some(other.to_secret())))
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
}

#[tokio::test]
async fn preset_is_honest_and_valid() {
    let factory = GmailProviderFactory::new();
    let presets = factory.presets();
    assert_eq!(presets.len(), 1);
    let p = &presets[0];
    assert!(p.validate().is_ok());
    assert_eq!(p.provider, ProviderKind::Gmail);
    assert_eq!(p.status, SupportStatus::FixtureTested);
    assert_eq!(p.auth_methods, vec![AuthMethod::Oauth2]);
    assert_eq!(p.domains, vec!["gmail.com", "googlemail.com"]);
    assert!(p.automatic_sent_copy);
    assert!(
        p.help_url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://developers.google.com/"))
    );
    assert!(p.imap.is_none() && p.smtp.is_none());
    assert!(factory.runtime().endpoints().is_google());
}

#[tokio::test]
async fn revoke_invalidates_the_refresh_token() {
    let fake = common::fake().await;
    let factory = GmailProviderFactory::with_runtime(common::runtime(&fake));
    let auth = authorization(&fake, &factory).await;
    let setup = factory
        .setup(&gmail_request(None), &setup_ctx(Some(auth)))
        .await
        .unwrap();
    let refresh = offtray_provider_gmail::GmailCredentials::from_secret(&setup.credentials)
        .unwrap()
        .refresh_token;
    assert!(fake.refresh_token_live(&refresh));
    factory
        .revoke(&setup.credentials, &CancellationToken::new())
        .await
        .unwrap();
    assert!(!fake.refresh_token_live(&refresh));
    // Revoking again is fine.
    factory
        .revoke(&setup.credentials, &CancellationToken::new())
        .await
        .unwrap();
}
