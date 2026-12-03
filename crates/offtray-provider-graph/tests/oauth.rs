//! OAuth flow, factory setup and adapter creation against the fake.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::many_single_char_names
)]

mod common;

use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use offtray_contracts::ErrorCategory;
use offtray_contracts::api::CreateAccountRequest;
use offtray_contracts::capabilities::{AuthMethod, ProviderKind, SupportStatus};
use offtray_contracts::microsoft::MicrosoftAccountRequest;
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, OAuthBeginRequest, ProviderFactory, ProviderSetupContext,
    SecretJson, SystemClock,
};
use offtray_contracts::validate::Validate;
use offtray_provider_graph::{
    GraphAuthorization, GraphCredentials, GraphProviderFactory, pkce_challenge,
};
use offtray_testkit_graph::{FakeGraph, Fault, FaultAction, FaultMatch, Route, TokenBehaviour};

use common::{CLIENT_ID, OWNER};

const LOOPBACK: &str = "http://127.0.0.1:47011/api/v1/oauth/callback";

fn begin_request(redirect: &str) -> OAuthBeginRequest {
    OAuthBeginRequest {
        client_id: CLIENT_ID.to_owned(),
        client_secret: None,
        redirect_uri: redirect.to_owned(),
        tenant: None,
    }
}

fn query(url: &str) -> HashMap<String, String> {
    let q = url.split_once('?').map_or_default(|x| x.1);
    form_urlencoded::parse(q.as_bytes()).into_owned().collect()
}

fn factory(fake: &FakeGraph) -> GraphProviderFactory {
    GraphProviderFactory::with_runtime(common::runtime(fake))
}

#[tokio::test]
async fn begin_builds_a_pkce_url_with_minimal_scopes_and_no_secret() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let flow = factory.oauth().unwrap();
    let begin = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let url = &begin.authorization_url;
    assert!(
        url.starts_with(&format!(
            "http://{}/common/oauth2/v2.0/authorize?",
            fake.addr()
        )),
        "{url}"
    );
    let q = query(url);
    assert_eq!(q["client_id"], CLIENT_ID);
    assert_eq!(q["redirect_uri"], LOOPBACK);
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["response_mode"], "query");
    assert_eq!(
        q["scope"],
        "offline_access https://graph.microsoft.com/Mail.ReadWrite https://graph.microsoft.com/Mail.Send https://graph.microsoft.com/User.Read"
    );
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["prompt"], "select_account");
    assert_eq!(q["state"], begin.state);
    for broad in [
        "Mail.ReadWrite.Shared",
        "Mail.Send.Shared",
        "openid",
        ".default",
        "MailboxSettings",
    ] {
        assert!(!q["scope"].contains(broad), "{broad} must not be requested");
    }
    assert!(!url.contains("client_secret"));
    let pending = begin.pending.expose();
    let verifier = pending["codeVerifier"].as_str().unwrap();
    assert!((43..=128).contains(&verifier.len()));
    assert_eq!(q["code_challenge"], pkce_challenge(verifier));
    assert_ne!(verifier, begin.state);
    assert_eq!(begin.state.len(), 43);
    let dbg = format!("{begin:?}");
    assert!(!dbg.contains(&begin.state) && !dbg.contains(verifier));
}

#[tokio::test]
async fn tenant_is_chosen_and_validated() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let flow = factory.oauth().unwrap();
    for (tenant, path) in [
        ("consumers", "consumers"),
        ("Organizations", "organizations"),
        (
            "11111111-2222-4333-8444-555555555555",
            "11111111-2222-4333-8444-555555555555",
        ),
        ("Contoso.Example.com", "contoso.example.com"),
    ] {
        let mut req = begin_request(LOOPBACK);
        req.tenant = Some(tenant.to_owned());
        let b = flow.begin(&req).unwrap();
        assert!(
            b.authorization_url
                .contains(&format!("/{path}/oauth2/v2.0/authorize?")),
            "{tenant}"
        );
        assert_eq!(b.pending.expose()["tenant"], path);
    }
    for bad in ["", "bad tenant", "../common", "common/x", "a"] {
        let mut req = begin_request(LOOPBACK);
        req.tenant = Some(bad.to_owned());
        let e = flow.begin(&req).unwrap_err();
        assert_eq!(e.diagnostic.as_deref(), Some("oauth:tenant"), "{bad}");
    }
}

#[tokio::test]
async fn state_and_verifier_are_unique() {
    let fake = common::fake().await;
    let factory = factory(&fake);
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
async fn secrets_bad_client_ids_and_bad_redirects_are_refused() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let flow = factory.oauth().unwrap();
    assert!(
        flow.begin(&begin_request(
            "https://mail.example.test/api/v1/oauth/callback"
        ))
        .is_ok()
    );
    let mut with_secret = begin_request(LOOPBACK);
    with_secret.client_secret = Some("fake-secret".to_owned());
    let e = flow.begin(&with_secret).unwrap_err();
    assert_eq!(e.diagnostic.as_deref(), Some("oauth:client-secret"));
    for bad_id in [
        "short",
        "100000000001-fakeclient.apps.example.test",
        "00000000-0000-4000-8000-00000000c1dz",
    ] {
        let mut req = begin_request(LOOPBACK);
        req.client_id = bad_id.to_owned();
        let e = flow.begin(&req).unwrap_err();
        assert_eq!(e.diagnostic.as_deref(), Some("oauth:client-id"), "{bad_id}");
    }
    for bad in [
        "http://localhost:47011/cb",
        "http://[::1]:47011/cb",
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
}

#[tokio::test]
async fn complete_exchanges_the_code_and_reads_the_mailbox_address() {
    let fake = common::fake().await;
    // Registered without the port, as the docs tell the owner to do.
    fake.register_redirect(CLIENT_ID, "http://127.0.0.1/api/v1/oauth/callback");
    let factory = factory(&fake);
    let flow = factory.oauth().unwrap();
    let begin = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let consent = fake.consent(&begin.authorization_url).unwrap();
    assert_eq!(consent.state, begin.state);
    assert_eq!(consent.tenant, "common");
    let done = flow
        .complete(&begin.pending, &consent.code, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.email_address, OWNER);
    let auth = GraphAuthorization::from_secret(&done.authorization).unwrap();
    assert_eq!(auth.email_address, OWNER);
    assert_eq!(auth.credentials.client_id, CLIENT_ID);
    assert_eq!(auth.credentials.tenant, "common");
    assert!(fake.refresh_token_live(&auth.credentials.refresh_token));
    assert!(auth.credentials.access_token_expires_at.is_some());
    let log = fake.requests();
    let token = log.iter().find(|r| r.route == Route::Token).unwrap();
    assert!(!token.bearer_present, "no bearer to the token endpoint");
    assert!(log.iter().any(|r| r.route == Route::Me && r.bearer_present));
    assert_eq!(fake.token_tenants(), vec!["common".to_owned()]);
    // The code is single use: invalid_grant is an auth error.
    let again = flow
        .complete(&begin.pending, &consent.code, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(again.category, ErrorCategory::Auth);
    assert!(format!("{:?}", done.authorization).contains("redacted"));
}

#[tokio::test]
async fn a_mailbox_without_mail_uses_the_user_principal_name() {
    let fake = common::fake().await;
    fake.set_profile_mail(None);
    let factory = factory(&fake);
    let flow = factory.oauth().unwrap();
    let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&b.authorization_url).unwrap();
    let done = flow
        .complete(&b.pending, &c.code, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(done.email_address, OWNER);
}

#[tokio::test]
async fn missing_mail_scopes_are_refused() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let flow = factory.oauth().unwrap();
    fake.set_token_behaviour(TokenBehaviour {
        granted_scope: Some("https://graph.microsoft.com/User.Read".to_owned()),
        ..TokenBehaviour::default()
    });
    let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&b.authorization_url).unwrap();
    let e = flow
        .complete(&b.pending, &c.code, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.diagnostic.as_deref(), Some("oauth:scope-missing"));
    assert!(!fake.requests().iter().any(|r| r.route == Route::Me));
}

#[tokio::test]
async fn exchange_failures_are_classified() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let flow = factory.oauth().unwrap();
    let cancel = CancellationToken::new();
    let b = flow.begin(&begin_request(LOOPBACK)).unwrap();
    // Wrong code.
    let e = flow
        .complete(&b.pending, "fake-code-unknown", &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_eq!(
        e.diagnostic.as_deref(),
        Some("oauth:400:invalid_grant:AADSTS70000")
    );
    // Code from another flow: PKCE fails.
    let other = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&other.authorization_url).unwrap();
    let e = flow
        .complete(&b.pending, &c.code, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    // Redirect registered under "Web": a confidential client is expected.
    fake.set_token_behaviour(TokenBehaviour {
        web_platform_redirect: true,
        ..TokenBehaviour::default()
    });
    let w = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&w.authorization_url).unwrap();
    let e = flow
        .complete(&w.pending, &c.code, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert!(
        e.message.contains("Mobile and desktop applications"),
        "{}",
        e.message
    );
    assert_eq!(
        e.diagnostic.as_deref(),
        Some("oauth:401:invalid_client:AADSTS7000218")
    );
    fake.set_token_behaviour(TokenBehaviour::default());
    // Admin consent required.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::Token),
            FaultAction::oauth_error(400, "invalid_grant", 65_001),
        )
        .once(),
    );
    let a = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&a.authorization_url).unwrap();
    let e = flow
        .complete(&a.pending, &c.code, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert!(e.message.contains("administrator"), "{}", e.message);
    // Token endpoint down.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::Token),
            FaultAction::server_error(503),
        )
        .once(),
    );
    let d = flow.begin(&begin_request(LOOPBACK)).unwrap();
    let c = fake.consent(&d.authorization_url).unwrap();
    let e = flow
        .complete(&d.pending, &c.code, &cancel)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
    // Garbage pending state and codes.
    assert!(
        flow.complete(&SecretJson::default(), "x", &cancel)
            .await
            .is_err()
    );
    assert!(flow.complete(&d.pending, "", &cancel).await.is_err());
    assert!(
        flow.complete(&d.pending, "bad code", &cancel)
            .await
            .is_err()
    );
    let gone = CancellationToken::new();
    gone.cancel();
    assert!(
        flow.complete(&d.pending, "x", &gone)
            .await
            .unwrap_err()
            .is_cancelled()
    );
}

async fn authorization(fake: &FakeGraph, factory: &GraphProviderFactory) -> SecretJson {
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

fn request(name: Option<&str>) -> CreateAccountRequest {
    CreateAccountRequest::MicrosoftGraph(MicrosoftAccountRequest {
        authorization_id: "auth-1".to_owned(),
        display_name: name.map(str::to_owned),
    })
}

#[tokio::test]
async fn setup_verifies_the_profile_and_splits_config_from_secrets() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let auth = authorization(&fake, &factory).await;
    let setup = factory
        .setup(&request(Some("Home mail")), &setup_ctx(Some(auth.clone())))
        .await
        .unwrap();
    assert_eq!(setup.email_address, OWNER);
    assert_eq!(setup.display_name, "Home mail");
    assert_eq!(setup.preset_id.as_deref(), Some("microsoft"));
    let config = setup.config.to_string();
    for secret in ["fake-ms-access", "fake-ms-refresh", CLIENT_ID] {
        assert!(!config.contains(secret), "config contains {secret}");
    }
    assert!(config.contains("\"tenant\":\"common\""), "{config}");
    let creds = setup.credentials.expose().to_string();
    assert!(creds.contains("fake-ms-refresh"));
    let ctx = AdapterContext {
        account_alias: "acct-1".to_owned(),
        config: setup.config.clone(),
        credentials: setup.credentials.clone(),
        credential_sink: Arc::new(common::MemorySink::default()),
        state: Arc::new(common::MemoryState::default()),
        clock: Arc::new(SystemClock),
    };
    let adapter = factory.create_adapter(ctx.clone()).unwrap();
    assert_eq!(adapter.kind(), ProviderKind::MicrosoftGraph);
    adapter.connect(&CancellationToken::new()).await.unwrap();

    let e = factory
        .setup(&request(None), &setup_ctx(None))
        .await
        .unwrap_err();
    assert_eq!(e.diagnostic.as_deref(), Some("setup:authorization-missing"));
    let e = factory
        .setup(&request(None), &setup_ctx(Some(SecretJson::default())))
        .await
        .unwrap_err();
    assert!(matches!(
        e.category,
        ErrorCategory::Permanent | ErrorCategory::Auth
    ));
    let gmail = CreateAccountRequest::Gmail(offtray_contracts::api::GmailAccountRequest {
        authorization_id: "auth-1".to_owned(),
        display_name: None,
    });
    let e = factory
        .setup(&gmail, &setup_ctx(Some(auth)))
        .await
        .unwrap_err();
    assert_eq!(e.diagnostic.as_deref(), Some("setup:provider"));

    let mut bad = ctx.clone();
    bad.config = serde_json::json!({ "version": 1, "emailAddress": "x", "displayName": "", "tenant": "common" });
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
    bad.config = serde_json::json!({ "version": 1, "emailAddress": OWNER, "displayName": "", "tenant": "common", "password": "x" });
    assert!(factory.create_adapter(bad).is_err());
}

#[tokio::test]
async fn setup_refreshes_an_expired_authorization_and_rejects_another_account() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let auth = authorization(&fake, &factory).await;
    let mut parsed = GraphAuthorization::from_secret(&auth).unwrap();
    parsed.credentials.access_token_expires_at = Some(0);
    let before = fake.refresh_requests();
    let setup = factory
        .setup(&request(None), &setup_ctx(Some(parsed.to_secret())))
        .await
        .unwrap();
    assert_eq!(fake.refresh_requests(), before + 1);
    // The rotated refresh token is what gets stored.
    let stored = GraphCredentials::from_secret(&setup.credentials).unwrap();
    assert_ne!(stored.refresh_token, parsed.credentials.refresh_token);

    let mut other = GraphAuthorization::from_secret(&auth).unwrap();
    other.email_address = "someone-else@mailbox.example".to_owned();
    let e = factory
        .setup(&request(None), &setup_ctx(Some(other.to_secret())))
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
}

#[tokio::test]
async fn preset_is_honest_and_valid() {
    let factory = GraphProviderFactory::new();
    let presets = factory.presets();
    assert_eq!(presets.len(), 1);
    let p = &presets[0];
    assert!(p.validate().is_ok());
    assert_eq!(p.id, "microsoft");
    assert_eq!(p.provider, ProviderKind::MicrosoftGraph);
    assert_eq!(p.status, SupportStatus::FixtureTested);
    assert_eq!(p.auth_methods, vec![AuthMethod::Oauth2]);
    assert_eq!(
        p.domains,
        vec!["outlook.com", "hotmail.com", "live.com", "msn.com"]
    );
    assert!(p.automatic_sent_copy);
    assert!(
        p.help_url
            .as_deref()
            .is_some_and(|u| u.starts_with("https://learn.microsoft.com/"))
    );
    assert!(
        p.notes
            .iter()
            .any(|n| n.contains("never asks for your Microsoft password"))
    );
    assert!(p.imap.is_none() && p.smtp.is_none());
    assert!(factory.runtime().endpoints().is_microsoft());
}

#[tokio::test]
async fn revoke_makes_no_request_and_succeeds() {
    let fake = common::fake().await;
    let factory = factory(&fake);
    let auth = authorization(&fake, &factory).await;
    let setup = factory
        .setup(&request(None), &setup_ctx(Some(auth)))
        .await
        .unwrap();
    fake.clear_requests();
    factory
        .revoke(&setup.credentials, &CancellationToken::new())
        .await
        .unwrap();
    assert!(
        fake.requests().is_empty(),
        "Microsoft has no revocation endpoint; nothing is sent"
    );
}
