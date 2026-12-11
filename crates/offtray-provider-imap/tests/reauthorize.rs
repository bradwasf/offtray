//! Re-authorising an existing account (`ProviderFactory::reauthorize`)
//! against the protocol fakes: the new password is checked with a full IMAP
//! and SMTP sign-in from the stored config, the result binds to the same
//! mailbox (address, IMAP user name, servers and trust settings unchanged),
//! and a failure returns nothing to persist.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::large_futures
)]

mod common;

use std::sync::Arc;

use common::{Profile, cancel};
use offtray_contracts::ErrorCategory;
use offtray_contracts::api::{
    ImapSmtpReauthorization, OAuthReauthorization, ReauthorizeAccountRequest,
};
use offtray_contracts::provider::{ProviderFactory, ProviderSetupContext, SystemClock};
use offtray_provider_imap::ImapSmtpConfig;
use offtray_provider_imap::presets::UsernameForm;
use offtray_testkit_protocols::User;

const ADDRESS: &str = "dana@example.test";
const SMTP_NAME: &str = "dana-send";
/// The password the account was set up with, now changed at the provider.
const OLD_PASSWORD: &str = "synthetic-old-pass";
const NEW_PASSWORD: &str = "synthetic-new-pass-4b1e";

fn profile() -> Profile {
    Profile {
        imap_users: Some(vec![User::new(ADDRESS, NEW_PASSWORD)]),
        smtp_users: Some(vec![
            User::new(ADDRESS, NEW_PASSWORD),
            User::new(SMTP_NAME, NEW_PASSWORD),
        ]),
        ..Profile::full()
    }
}

/// What `setup` stored for the account, before its password changed.
fn stored(h: &common::Harness) -> ImapSmtpConfig {
    ImapSmtpConfig {
        version: ImapSmtpConfig::VERSION,
        imap: h.imap_endpoint(),
        smtp: h.smtp_endpoint(),
        username: ADDRESS.to_owned(),
        smtp_username: None,
        imap_username_form: Some(UsernameForm::EmailAddress),
        email_address: ADDRESS.to_owned(),
        display_name: "Dana (home)".to_owned(),
        preset_id: Some("custom".to_owned()),
        allow_private_network: true,
        extra_ca_pem: Some(h.pki.ca_cert_pem.clone()),
    }
}

fn ctx() -> ProviderSetupContext {
    ProviderSetupContext {
        cancel: cancel(),
        clock: Arc::new(SystemClock),
        authorization: None,
    }
}

fn password(password: &str, smtp: Option<&str>) -> ReauthorizeAccountRequest {
    ReauthorizeAccountRequest::ImapSmtp(ImapSmtpReauthorization {
        password: password.to_owned(),
        smtp_username: smtp.map(str::to_owned),
    })
}

#[tokio::test]
async fn a_new_password_renews_the_same_mailbox() {
    let h = harness!(profile());
    let config = serde_json::to_value(stored(&h)).unwrap();

    // The old password fails at the IMAP sign-in: nothing to persist.
    let e = h
        .factory
        .reauthorize(&config, &password(OLD_PASSWORD, None), &ctx())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth, "{e:?}");
    assert!(!e.message.contains(OLD_PASSWORD));

    // The new one signs in to IMAP and SMTP and keeps everything else.
    let renewed = h
        .factory
        .reauthorize(&config, &password(NEW_PASSWORD, None), &ctx())
        .await
        .unwrap();
    assert_eq!(renewed.email_address, ADDRESS);
    let renewed_config = ImapSmtpConfig::from_json(&renewed.config).unwrap();
    assert_eq!(renewed_config, stored(&h), "only the secret changes");
    assert_eq!(
        renewed.credentials.expose()["password"],
        serde_json::json!(NEW_PASSWORD)
    );
    // The config never holds the secret.
    assert!(!renewed.config.to_string().contains(NEW_PASSWORD));
    let logins: Vec<(String, bool)> = h
        .fakes
        .smtp_auth_log(&h.smtp)
        .await
        .unwrap()
        .into_iter()
        .map(|a| (a.username, a.success))
        .collect();
    assert_eq!(logins, [(ADDRESS.to_owned(), true)]);
    h.finish().await;
}

#[tokio::test]
async fn a_changed_smtp_user_name_is_checked_and_stored() {
    let h = harness!(profile());
    let config = serde_json::to_value(stored(&h)).unwrap();

    // An SMTP user name the server does not know: refused, nothing returned.
    let e = h
        .factory
        .reauthorize(
            &config,
            &password(NEW_PASSWORD, Some("nobody-send")),
            &ctx(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Auth, "{e:?}");

    let renewed = h
        .factory
        .reauthorize(&config, &password(NEW_PASSWORD, Some(SMTP_NAME)), &ctx())
        .await
        .unwrap();
    let renewed_config = ImapSmtpConfig::from_json(&renewed.config).unwrap();
    assert_eq!(renewed_config.smtp_username.as_deref(), Some(SMTP_NAME));
    assert_eq!(renewed_config.username, ADDRESS, "IMAP user name kept");
    assert_eq!(renewed_config.email_address, ADDRESS);

    // Back to the IMAP user name: nothing separate is stored any more.
    let mut separate = stored(&h);
    separate.smtp_username = Some(SMTP_NAME.to_owned());
    let config = serde_json::to_value(separate).unwrap();
    let kept = h
        .factory
        .reauthorize(&config, &password(NEW_PASSWORD, None), &ctx())
        .await
        .unwrap();
    assert_eq!(
        ImapSmtpConfig::from_json(&kept.config)
            .unwrap()
            .smtp_username
            .as_deref(),
        Some(SMTP_NAME),
        "absent: the current SMTP user name stays"
    );
    let same = h
        .factory
        .reauthorize(&config, &password(NEW_PASSWORD, Some(ADDRESS)), &ctx())
        .await
        .unwrap();
    assert_eq!(
        ImapSmtpConfig::from_json(&same.config)
            .unwrap()
            .smtp_username,
        None
    );
    h.finish().await;
}

#[tokio::test]
async fn requests_for_another_provider_or_broken_configs_are_refused() {
    let h = harness!(profile());
    let config = serde_json::to_value(stored(&h)).unwrap();
    let oauth = ReauthorizeAccountRequest::Gmail(OAuthReauthorization {
        authorization_id: "auth-1".to_owned(),
    });
    let e = h
        .factory
        .reauthorize(&config, &oauth, &ctx())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent, "{e:?}");
    let e = h
        .factory
        .reauthorize(
            &serde_json::json!({ "version": 1 }),
            &password(NEW_PASSWORD, None),
            &ctx(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Permanent, "{e:?}");
    // Neither attempt reached the server.
    assert_eq!(h.fakes.imap_auth_log(&h.imap).await.unwrap(), Vec::new());
    h.finish().await;
}
