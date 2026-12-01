//! Separate IMAP and SMTP user names, and the one documented IMAP fallback
//! (name part first, full address once) for user names derived from a
//! preset's guidance (iCloud). Everything runs against the protocol fakes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    clippy::large_futures
)]

mod common;

use std::sync::Arc;

use bytes::Bytes;
use common::{PASSWORD, Profile, cancel};
use offtray_contracts::ErrorCategory;
use offtray_contracts::api::{
    AccountTestStepName, CreateAccountRequest, ImapSmtpAccountRequest, ImapSmtpSettings,
    PasswordAuth, PasswordAuthType,
};
use offtray_contracts::provider::{
    Envelope, ProviderAdapter, ProviderError, ProviderFactory, ProviderSetupContext, SendRequest,
    SendStatus, SystemClock,
};
use offtray_provider_imap::ImapSmtpConfig;
use offtray_provider_imap::presets::{UsernameForm, preset_by_id, username_guidance};
use offtray_testkit_protocols::{SyntheticMessage, User};

/// Synthetic account: the name part and the full address.
const NAME: &str = "alice";
const ADDRESS: &str = "alice@example.test";

fn profile(imap_user: &str, smtp_user: &str) -> Profile {
    Profile {
        imap_users: Some(vec![User::new(imap_user, PASSWORD)]),
        smtp_users: Some(vec![User::new(smtp_user, PASSWORD)]),
        ..Profile::full()
    }
}

/// The settings a client sends after deriving the user names from iCloud's
/// guidance: name part for IMAP (full address once as fallback), full
/// address for SMTP.
fn derived(h: &common::Harness) -> ImapSmtpSettings {
    let names = username_guidance("icloud")
        .unwrap()
        .derive(ADDRESS)
        .unwrap();
    ImapSmtpSettings {
        imap: h.imap_endpoint(),
        smtp: h.smtp_endpoint(),
        auth: PasswordAuth {
            auth_type: PasswordAuthType::Password,
            username: names.imap,
            smtp_username: Some(names.smtp),
            imap_username_fallback: names.imap_fallback,
            password: PASSWORD.to_owned(),
        },
        allow_private_network: true,
        extra_ca_pem: Some(h.pki.ca_cert_pem.clone()),
    }
}

/// Settings as the owner typed them: one user name, no fallback.
fn typed(h: &common::Harness, username: &str, smtp: Option<&str>) -> ImapSmtpSettings {
    let mut s = derived(h);
    username.clone_into(&mut s.auth.username);
    s.auth.smtp_username = smtp.map(str::to_owned);
    s.auth.imap_username_fallback = None;
    s
}

fn request(settings: ImapSmtpSettings) -> CreateAccountRequest {
    // A custom account on the fakes: the public iCloud preset would force
    // Apple's servers. The fallback depends on the request, not the preset.
    CreateAccountRequest::ImapSmtp(ImapSmtpAccountRequest {
        preset_id: Some("custom".to_owned()),
        display_name: "Test User".to_owned(),
        email_address: ADDRESS.to_owned(),
        settings,
    })
}

fn ctx() -> ProviderSetupContext {
    ProviderSetupContext {
        cancel: cancel(),
        clock: Arc::new(SystemClock),
        authorization: None,
    }
}

async fn setup(
    h: &common::Harness,
    settings: ImapSmtpSettings,
) -> Result<ImapSmtpConfig, ProviderError> {
    let setup = h.factory.setup(&request(settings), &ctx()).await?;
    Ok(ImapSmtpConfig::from_json(&setup.config).unwrap())
}

async fn imap_attempts(h: &common::Harness) -> Vec<bool> {
    h.fakes
        .imap_auth_log(&h.imap)
        .await
        .unwrap()
        .iter()
        .map(|a| a.success)
        .collect()
}

async fn smtp_logins(h: &common::Harness) -> Vec<(String, bool)> {
    h.fakes
        .smtp_auth_log(&h.smtp)
        .await
        .unwrap()
        .into_iter()
        .map(|a| (a.username, a.success))
        .collect()
}

fn send_request() -> SendRequest {
    let raw = SyntheticMessage::new("Hello")
        .from(&format!("Test User <{ADDRESS}>"))
        .to(&["to@example.test"])
        .message_id("<names-1@example.test>")
        .body("Hello");
    SendRequest {
        raw: Bytes::from(raw.to_bytes()),
        envelope: Envelope {
            from: ADDRESS.to_owned(),
            to: vec!["to@example.test".to_owned()],
        },
        identity_key: "primary".to_owned(),
        draft_key: None,
        message_id: "<names-1@example.test>".to_owned(),
    }
}

#[test]
fn icloud_guidance_matches_apples_page() {
    let g = username_guidance("icloud").unwrap();
    assert_eq!(g.imap, UsernameForm::LocalPart);
    assert_eq!(g.imap_fallback, Some(UsernameForm::EmailAddress));
    assert_eq!(g.smtp, UsernameForm::EmailAddress);
    let names = g.derive("someone@icloud.example").unwrap();
    assert_eq!(names.imap, "someone");
    assert_eq!(
        names.imap_fallback.as_deref(),
        Some("someone@icloud.example")
    );
    assert_eq!(names.smtp, "someone@icloud.example");
    assert!(g.derive("no-at-sign").is_none());
    assert!(g.derive("@example.test").is_none());
    // Only iCloud documents different forms; the others have no guidance.
    for id in [
        "fastmail", "yahoo", "zoho", "zoho-pro", "gmx", "mail-com", "custom",
    ] {
        assert!(preset_by_id(id).is_some());
        assert!(username_guidance(id).is_none(), "{id}");
    }
}

#[test]
fn configs_stored_before_the_smtp_user_name_still_load() {
    // Exactly what `setup` persisted before the field existed.
    let old = serde_json::json!({
        "version": 1,
        "imap": {"host": "imap.example.test", "port": 993, "security": "tls"},
        "smtp": {"host": "smtp.example.test", "port": 465, "security": "tls"},
        "username": "user@example.test",
        "emailAddress": "user@example.test",
        "displayName": "Test User",
        "presetId": "custom",
        "allowPrivateNetwork": false,
        "extraCaPem": null
    });
    let config = ImapSmtpConfig::from_json(&old).unwrap();
    assert_eq!(config.smtp_username, None);
    assert_eq!(config.imap_username_form, None);
    assert_eq!(config.smtp_login(), "user@example.test");
    // And serializing it again adds nothing new.
    let again = serde_json::to_value(&config).unwrap();
    assert_eq!(again, old);
    // A stored SMTP user name is checked like the IMAP one.
    let mut bad = old;
    bad["smtpUsername"] = serde_json::json!("");
    assert_eq!(
        ImapSmtpConfig::from_json(&bad)
            .unwrap_err()
            .diagnostic
            .as_deref(),
        Some("config:smtpUsername")
    );
}

#[tokio::test]
async fn name_part_server_signs_in_once_and_smtp_uses_the_full_address() {
    let h = harness!(profile(NAME, ADDRESS));
    let config = setup(&h, derived(&h)).await.unwrap();
    assert_eq!(config.username, NAME);
    assert_eq!(config.smtp_username.as_deref(), Some(ADDRESS));
    assert_eq!(config.imap_username_form, Some(UsernameForm::LocalPart));
    assert_eq!(imap_attempts(&h).await, [true]);
    assert_eq!(smtp_logins(&h).await, [(ADDRESS.to_owned(), true)]);

    // The connection test says which form worked, without the address.
    let result = h
        .factory
        .test_connection(&derived(&h), &cancel())
        .await
        .unwrap();
    assert!(result.ok, "{result:?}");
    let step = result
        .steps
        .iter()
        .find(|s| s.name == AccountTestStepName::ImapAuth)
        .unwrap();
    let message = step.message.as_deref().unwrap();
    assert!(message.contains("name part"), "{message}");
    assert!(!message.contains(NAME) && !message.contains('@'));

    // The stored config: IMAP as the name part, sending as the full address.
    let adapter = h.adapter_with(&config, PASSWORD);
    adapter.connect(&cancel()).await.unwrap();
    let identities = adapter.list_identities(&cancel()).await.unwrap();
    assert!(identities[0].provider_confirmed);
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Accepted, "{outcome:?}");
    let logins = smtp_logins(&h).await;
    assert!(
        logins.iter().all(|(u, ok)| u == ADDRESS && *ok),
        "{logins:?}"
    );
    assert_eq!(imap_attempts(&h).await.iter().filter(|ok| !**ok).count(), 0);
    adapter.disconnect(&cancel()).await;
    h.finish().await;
}

#[tokio::test]
async fn full_address_server_gets_exactly_one_retry_and_the_form_is_recorded() {
    let h = harness!(profile(ADDRESS, ADDRESS));
    let config = setup(&h, derived(&h)).await.unwrap();
    assert_eq!(config.username, ADDRESS);
    assert_eq!(config.imap_username_form, Some(UsernameForm::EmailAddress));
    // SMTP already uses the full address: nothing separate to store.
    assert_eq!(config.smtp_username, None);
    assert_eq!(config.smtp_login(), ADDRESS);
    assert_eq!(imap_attempts(&h).await, [false, true]);
    assert_eq!(smtp_logins(&h).await, [(ADDRESS.to_owned(), true)]);

    let result = h
        .factory
        .test_connection(&derived(&h), &cancel())
        .await
        .unwrap();
    assert!(result.ok, "{result:?}");
    let step = result
        .steps
        .iter()
        .find(|s| s.name == AccountTestStepName::ImapAuth)
        .unwrap();
    let message = step.message.as_deref().unwrap();
    assert!(message.contains("full email address"), "{message}");
    assert!(!message.contains(NAME) && !message.contains('@'));
    assert_eq!(imap_attempts(&h).await, [false, true, false, true]);

    // At runtime the stored form is used directly: no further failed attempt.
    let adapter = h.adapter_with(&config, PASSWORD);
    adapter.connect(&cancel()).await.unwrap();
    assert_eq!(imap_attempts(&h).await.iter().filter(|ok| !**ok).count(), 2);
    adapter.disconnect(&cancel()).await;
    h.finish().await;
}

#[tokio::test]
async fn both_forms_rejected_is_one_auth_error_after_exactly_two_attempts() {
    let h = harness!(profile("someone-else@example.test", ADDRESS));
    let e = setup(&h, derived(&h)).await.unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_eq!(e.diagnostic.as_deref(), Some("imap:auth:both-forms"));
    assert!(!e.message.contains('@') && !e.message.contains(NAME));
    assert_eq!(imap_attempts(&h).await, [false, false]);
    // SMTP is never tried when IMAP sign-in failed during setup.
    assert!(smtp_logins(&h).await.is_empty());

    let result = h
        .factory
        .test_connection(&derived(&h), &cancel())
        .await
        .unwrap();
    assert!(!result.ok);
    let step = result
        .steps
        .iter()
        .find(|s| s.name == AccountTestStepName::ImapAuth)
        .unwrap();
    assert!(!step.ok);
    assert_eq!(step.error_category, Some(ErrorCategory::Auth));
    assert!(step.message.as_deref().unwrap().contains("both"));
    assert_eq!(imap_attempts(&h).await, [false, false, false, false]);
    h.finish().await;
}

#[tokio::test]
async fn a_wrong_password_is_not_retried_more_than_once() {
    let h = harness!(profile(NAME, ADDRESS));
    let mut settings = derived(&h);
    settings.auth.password = "wrong".to_owned();
    let e = setup(&h, settings).await.unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_eq!(imap_attempts(&h).await, [false, false]);
    h.finish().await;
}

#[tokio::test]
async fn typed_user_names_are_never_altered_or_retried() {
    // The owner typed the name part: rejected once, never retried with the address.
    let h = harness!(profile(ADDRESS, ADDRESS));
    let e = setup(&h, typed(&h, NAME, None)).await.unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth);
    assert_ne!(e.diagnostic.as_deref(), Some("imap:auth:both-forms"));
    assert_eq!(imap_attempts(&h).await, [false]);
    let result = h
        .factory
        .test_connection(&typed(&h, NAME, Some(ADDRESS)), &cancel())
        .await
        .unwrap();
    assert!(!result.ok);
    assert_eq!(imap_attempts(&h).await, [false, false]);
    h.finish().await;

    // The owner typed the full address: stored exactly, no form recorded.
    let h = harness!(profile(ADDRESS, ADDRESS));
    let config = setup(&h, typed(&h, ADDRESS, None)).await.unwrap();
    assert_eq!(config.username, ADDRESS);
    assert_eq!(config.smtp_username, None);
    assert_eq!(config.imap_username_form, None);
    assert_eq!(imap_attempts(&h).await, [true]);
    let result = h
        .factory
        .test_connection(&typed(&h, ADDRESS, None), &cancel())
        .await
        .unwrap();
    assert!(result.ok);
    assert!(
        result.steps.iter().all(|s| s.message.is_none()),
        "{result:?}"
    );
    h.finish().await;

    // A typed name with a separate SMTP name: both used as typed.
    let h = harness!(profile("imap-login", "smtp-login"));
    let config = setup(&h, typed(&h, "imap-login", Some("smtp-login")))
        .await
        .unwrap();
    assert_eq!(config.username, "imap-login");
    assert_eq!(config.smtp_username.as_deref(), Some("smtp-login"));
    assert_eq!(config.imap_username_form, None);
    assert_eq!(imap_attempts(&h).await, [true]);
    assert_eq!(smtp_logins(&h).await, [("smtp-login".to_owned(), true)]);
    h.finish().await;
}

#[tokio::test]
async fn smtp_falls_back_to_the_imap_user_name_when_absent() {
    let h = harness!(profile(ADDRESS, ADDRESS));
    let result = h
        .factory
        .test_connection(&typed(&h, ADDRESS, None), &cancel())
        .await
        .unwrap();
    assert!(result.ok, "{result:?}");
    assert_eq!(smtp_logins(&h).await, [(ADDRESS.to_owned(), true)]);
    h.finish().await;
}

#[tokio::test]
async fn a_fallback_that_is_not_the_full_form_of_the_user_name_is_refused_before_connecting() {
    let h = harness!(profile(NAME, ADDRESS));
    for (username, fallback) in [
        // not the same name part
        (NAME, "bob@example.test"),
        // the user name is already a full address
        (ADDRESS, ADDRESS),
        // not an address
        (NAME, "alice"),
        // a different account than `emailAddress` (setup only)
        (NAME, "alice@other.example.test"),
    ] {
        let mut s = derived(&h);
        username.clone_into(&mut s.auth.username);
        s.auth.imap_username_fallback = Some(fallback.to_owned());
        let e = setup(&h, s.clone()).await.unwrap_err();
        assert_eq!(
            e.diagnostic.as_deref(),
            Some("setup:username-fallback"),
            "{username} {fallback}"
        );
        if fallback != "alice@other.example.test" {
            let e = h.factory.test_connection(&s, &cancel()).await.unwrap_err();
            assert_eq!(e.diagnostic.as_deref(), Some("setup:username-fallback"));
        }
    }
    let mut s = derived(&h);
    s.auth.smtp_username = Some("a\r\nb".to_owned());
    assert_eq!(
        setup(&h, s).await.unwrap_err().diagnostic.as_deref(),
        Some("setup:credentials")
    );
    assert!(imap_attempts(&h).await.is_empty());
    assert!(smtp_logins(&h).await.is_empty());
    h.finish().await;
}
