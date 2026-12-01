//! Connection, capabilities, mailboxes, error mapping, TLS policy and the
//! connection test against the fakes.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines,
    clippy::large_futures
)]

mod common;

use bytes::Bytes;
use common::{PASSWORD, Profile, USER, cancel, changes, drain, upserts};
use offtray_contracts::ErrorCategory;
use offtray_contracts::api::{
    AccountTestStepName, ImapSmtpSettings, PasswordAuth, PasswordAuthType,
};
use offtray_contracts::capabilities::{IncrementalSync, TransportSecurity};
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{
    Envelope, ProviderAdapter, ProviderFactory, SendRequest, SendStatus,
};
use offtray_testkit_protocols::{CertVariant, Fault, FaultAction, SyntheticMessage, TlsMode};

fn send_request() -> SendRequest {
    SendRequest {
        raw: Bytes::from(
            SyntheticMessage::new("x")
                .message_id("<x@example.test>")
                .to_bytes(),
        ),
        envelope: Envelope {
            from: USER.to_owned(),
            to: vec!["to@example.test".to_owned()],
        },
        identity_key: "primary".to_owned(),
        draft_key: None,
        message_id: "<x@example.test>".to_owned(),
    }
}

#[tokio::test]
async fn connects_over_implicit_tls_and_reports_the_hybrid_group() {
    let h = harness!(Profile::full());
    let adapter = h.adapter();
    assert!(
        !adapter.capabilities().r#move,
        "nothing promised before connect"
    );
    adapter.connect(&cancel()).await.unwrap();
    let tls = adapter.tls_info().unwrap();
    assert_eq!(tls.protocol, "TLSv1.3");
    assert!(tls.cipher.starts_with("TLS_"));
    // The Node fake (OpenSSL 3.5) offers X25519MLKEM768.
    assert_eq!(tls.key_exchange_group.as_deref(), Some("X25519MLKEM768"));
    assert!(tls.post_quantum);
    adapter.connect(&cancel()).await.unwrap(); // idempotent
    let auth = h.fakes.imap_auth_log(&h.imap).await.unwrap();
    assert_eq!(auth.len(), 1);
    assert!(auth[0].tls && auth[0].success);
    h.finish().await;
}

#[tokio::test]
async fn mandatory_starttls_authenticates_only_after_the_upgrade() {
    let h = harness!(Profile {
        imap_mode: TlsMode::Starttls,
        smtp_mode: TlsMode::Starttls,
        ..Profile::full()
    });
    let adapter = h.connected().await;
    assert_eq!(adapter.tls_info().unwrap().protocol, "TLSv1.3");
    let commands: Vec<String> = h
        .all_commands()
        .await
        .into_iter()
        .map(|c| c.command)
        .collect();
    let starttls = commands.iter().position(|c| c == "STARTTLS").unwrap();
    let auth = commands
        .iter()
        .position(|c| c == "AUTHENTICATE" || c == "LOGIN")
        .unwrap();
    assert!(starttls < auth);
    assert!(
        h.fakes
            .imap_auth_log(&h.imap)
            .await
            .unwrap()
            .iter()
            .all(|a| a.tls)
    );
    // SMTP over STARTTLS too.
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Accepted);
    assert!(
        h.fakes
            .smtp_auth_log(&h.smtp)
            .await
            .unwrap()
            .iter()
            .all(|a| a.secure)
    );
    h.finish().await;
}

#[tokio::test]
async fn capability_matrix() {
    type Case = (&'static str, Option<Vec<&'static str>>, Vec<&'static str>);
    let cases: Vec<Case> = vec![
        ("full", None, vec![]),
        ("no MOVE", None, vec!["MOVE"]),
        ("no MOVE, no UIDPLUS", None, vec!["MOVE", "UIDPLUS"]),
        ("no CONDSTORE", None, vec!["CONDSTORE"]),
        ("no IDLE", None, vec!["IDLE"]),
        ("no SPECIAL-USE", None, vec!["SPECIAL-USE"]),
        ("minimal", Some(vec!["IMAP4rev1", "AUTH=PLAIN"]), vec![]),
    ];
    for (name, capabilities, disable) in cases {
        let h = harness!(Profile {
            capabilities: capabilities.clone(),
            disable: disable.clone(),
            ..Profile::full()
        });
        let adapter = h.connected().await;
        let caps = adapter.capabilities();
        let has = |c: &str| capabilities.is_none() && !disable.contains(&c);
        let can_move = has("MOVE") || has("UIDPLUS");
        assert!(!caps.native_threads, "{name}");
        assert_eq!(caps.r#move, can_move, "{name}");
        // Without SPECIAL-USE the well-known names still find the default folders.
        assert_eq!(caps.archive, can_move, "{name}");
        assert_eq!(caps.trash, can_move, "{name}");
        assert_eq!(caps.spam, can_move, "{name}");
        assert_eq!(caps.push, has("IDLE"), "{name}");
        assert_eq!(caps.server_drafts, has("UIDPLUS") || has("MOVE"), "{name}");
        assert_eq!(
            caps.incremental_sync,
            if has("CONDSTORE") {
                IncrementalSync::Condstore
            } else {
                IncrementalSync::UidPoll
            },
            "{name}"
        );
        assert_eq!(caps.copy, has("UIDPLUS"), "{name}");
        assert!(caps.star && !caps.server_search && !caps.create_mailbox && !caps.send_as);
        h.finish().await;
    }
}

#[tokio::test]
async fn without_special_use_falls_back_to_well_known_names_once() {
    let h = harness!(Profile {
        capabilities: Some(vec!["IMAP4rev1", "AUTH=PLAIN", "MOVE", "UIDPLUS"]),
        ..Profile::full()
    });
    for folder in ["Spam", "Projects", "Projects/Sent"] {
        h.fakes
            .imap_create_folder(&h.imap, folder, None, true)
            .await
            .unwrap();
    }
    let adapter = h.connected().await;
    let mailboxes = adapter.list_mailboxes(&cancel()).await.unwrap();
    let role = |name: &str| {
        mailboxes
            .iter()
            .find(|m| m.path.join("/") == name)
            .and_then(|m| m.role)
    };
    assert_eq!(role("INBOX"), Some(MailboxRole::Inbox));
    assert_eq!(role("Sent"), Some(MailboxRole::Sent));
    assert_eq!(role("Junk"), Some(MailboxRole::Junk));
    assert_eq!(role("Spam"), None);
    assert_eq!(role("Projects/Sent"), None);
    assert!(adapter.capabilities().archive);
    h.finish().await;
}

#[tokio::test]
async fn decodes_modified_utf7_keeps_hierarchy_and_stable_keys() {
    let h = harness!(Profile::full());
    h.fakes
        .imap_create_folder(&h.imap, "Équipe", None, false)
        .await
        .unwrap();
    h.fakes
        .imap_create_folder(&h.imap, "Équipe/Réunions & Notes", None, true)
        .await
        .unwrap();
    let adapter = h.connected().await;
    let first = adapter.list_mailboxes(&cancel()).await.unwrap();
    let second = adapter.list_mailboxes(&cancel()).await.unwrap();
    assert_eq!(
        first.iter().map(|m| &m.key).collect::<Vec<_>>(),
        second.iter().map(|m| &m.key).collect::<Vec<_>>()
    );
    let parent = first.iter().find(|m| m.name == "Équipe").unwrap();
    let child = first.iter().find(|m| m.name == "Réunions & Notes").unwrap();
    assert!(!parent.selectable);
    assert_eq!(child.path, vec!["Équipe", "Réunions & Notes"]);
    assert_eq!(child.parent_key.as_ref(), Some(&parent.key));
    // Messages in the folder sync under the same key.
    h.seed("Équipe/Réunions & Notes", 1, 0).await;
    let messages = upserts(&changes(&drain(&adapter, None, None, 50).await));
    assert_eq!(messages[0].mailbox_keys, vec![child.key.clone()]);
    h.finish().await;
}

#[tokio::test]
async fn a_rejected_password_is_auth() {
    let h = harness!(Profile::full());
    let adapter = h.adapter_with(&h.config(), "wrong-password");
    let err = adapter.connect(&cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Auth);
    assert!(!err.message.contains(USER));
    h.finish().await;
}

#[tokio::test]
async fn throttling_is_rate_limited() {
    let h = harness!(Profile::full());
    h.seed("INBOX", 1, 0).await;
    let adapter = h.connected().await;
    let key = upserts(&changes(&drain(&adapter, None, None, 10).await))[0]
        .key
        .clone();
    h.fakes
        .imap_inject_fault(&h.imap, &Fault::new("EXAMINE", FaultAction::Throttle))
        .await
        .unwrap();
    let err = adapter.fetch_raw(&key, &cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::RateLimited);
    assert_eq!(err.diagnostic.as_deref(), Some("imap:NO:LIMIT"));
    h.fakes
        .imap_inject_fault(
            &h.imap,
            &Fault::new("EXAMINE", FaultAction::ThrottleBackoff { ms: 20 }),
        )
        .await
        .unwrap();
    let err = adapter.fetch_raw(&key, &cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::RateLimited);
    assert_eq!(err.retry_after, Some(std::time::Duration::from_millis(20)));
    h.finish().await;
}

#[tokio::test]
async fn unavailable_is_transient() {
    let h = harness!(Profile::full());
    let adapter = h.connected().await;
    h.fakes
        .imap_inject_fault(&h.imap, &Fault::new("LIST", FaultAction::no("UNAVAILABLE")))
        .await
        .unwrap();
    let err = adapter.list_mailboxes(&cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Transient);
    h.finish().await;
}

async fn tls_failure_profile(profile: Profile) {
    let h = harness!(profile);
    let adapter = h.adapter();
    let err = adapter.connect(&cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Tls, "{err:?}");
    assert!(h.fakes.imap_auth_log(&h.imap).await.unwrap().is_empty());
    let commands: Vec<String> = h
        .all_commands()
        .await
        .into_iter()
        .map(|c| c.command)
        .collect();
    assert!(!commands.iter().any(|c| c == "LOGIN" || c == "AUTHENTICATE"));
    // SMTP through the connection test: refused at connect, nothing sent.
    let result = h
        .factory
        .run_test(&settings(&h, true), Some("custom"), &cancel())
        .await;
    let smtp = result
        .steps
        .iter()
        .find(|s| s.name == AccountTestStepName::SmtpConnect)
        .unwrap();
    assert!(!smtp.ok);
    assert_eq!(smtp.error_category, Some(ErrorCategory::Tls));
    assert!(h.fakes.smtp_auth_log(&h.smtp).await.unwrap().is_empty());
    assert!(h.sent_envelopes().await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn certificate_failures_fail_closed_without_credentials() {
    for certificate in [
        CertVariant::Expired,
        CertVariant::WrongHostname,
        CertVariant::UntrustedCa,
        CertVariant::SelfSigned,
    ] {
        tls_failure_profile(Profile {
            certificate,
            ..Profile::full()
        })
        .await;
    }
}

#[tokio::test]
async fn smtp_certificate_failure_is_a_rejected_send_with_nothing_sent() {
    let h = harness!(Profile {
        smtp_certificate: Some(CertVariant::Expired),
        ..Profile::full()
    });
    let adapter = h.connected().await;
    let outcome = adapter.send(send_request(), &cancel()).await.unwrap();
    assert_eq!(outcome.status, SendStatus::Rejected);
    assert_eq!(outcome.error.unwrap().category, ErrorCategory::Tls);
    assert!(h.fakes.smtp_auth_log(&h.smtp).await.unwrap().is_empty());
    assert!(h.sent_envelopes().await.is_empty());
    h.finish().await;
}

#[tokio::test]
async fn starttls_required_but_not_offered_is_refused() {
    let h = harness!(Profile {
        imap_mode: TlsMode::Plaintext,
        smtp_mode: TlsMode::Plaintext,
        ..Profile::full()
    });
    let mut config = h.config();
    config.imap.security = TransportSecurity::Starttls;
    config.smtp.security = TransportSecurity::Starttls;
    let adapter = h.adapter_with(&config, PASSWORD);
    let err = adapter.connect(&cancel()).await.unwrap_err();
    assert_eq!(err.category, ErrorCategory::Tls);
    assert!(h.fakes.imap_auth_log(&h.imap).await.unwrap().is_empty());
    let commands: Vec<String> = h
        .all_commands()
        .await
        .into_iter()
        .map(|c| c.command)
        .collect();
    assert!(!commands.iter().any(|c| c == "LOGIN" || c == "AUTHENTICATE"));
    let mut s = settings(&h, true);
    s.imap.security = TransportSecurity::Starttls;
    s.smtp.security = TransportSecurity::Starttls;
    let result = h.factory.run_test(&s, Some("custom"), &cancel()).await;
    let smtp = result
        .steps
        .iter()
        .find(|s| s.name == AccountTestStepName::SmtpConnect)
        .unwrap();
    assert_eq!(smtp.error_category, Some(ErrorCategory::Tls));
    assert!(h.fakes.smtp_auth_log(&h.smtp).await.unwrap().is_empty());
    h.finish().await;
}

#[tokio::test]
async fn plaintext_only_server_is_refused_for_implicit_tls() {
    tls_failure_profile(Profile {
        imap_mode: TlsMode::Plaintext,
        smtp_mode: TlsMode::Plaintext,
        ..Profile::full()
    })
    .await;
}

#[tokio::test]
async fn private_ca_is_trusted_only_with_extra_ca_pem() {
    let h = harness!(Profile::full());
    let mut config = h.config();
    config.extra_ca_pem = None;
    let err = h
        .adapter_with(&config, PASSWORD)
        .connect(&cancel())
        .await
        .unwrap_err();
    assert_eq!(err.category, ErrorCategory::Tls);
    assert!(h.fakes.imap_auth_log(&h.imap).await.unwrap().is_empty());
    h.adapter().connect(&cancel()).await.unwrap();
    h.finish().await;
}

#[tokio::test]
async fn classical_fallback_is_reported_as_not_post_quantum() {
    let h = harness!(Profile {
        versions: Some(("TLSv1.2", "TLSv1.2")),
        curve: Some("P-256"),
        ..Profile::full()
    });
    let adapter = h.connected().await;
    let tls = adapter.tls_info().unwrap();
    assert_eq!(tls.protocol, "TLSv1.2");
    assert!(tls.cipher.starts_with("TLS_ECDHE_"));
    assert_eq!(tls.key_exchange_group.as_deref(), Some("secp256r1"));
    assert!(!tls.post_quantum);
    h.finish().await;
}

#[tokio::test]
async fn servers_without_an_acceptable_group_or_only_tls10_11_are_refused() {
    for profile in [
        Profile {
            curve: Some("P-384"),
            ..Profile::full()
        },
        Profile {
            versions: Some(("TLSv1", "TLSv1.1")),
            ..Profile::full()
        },
    ] {
        tls_failure_profile(profile).await;
    }
}

fn settings(h: &common::Harness, allow_private_network: bool) -> ImapSmtpSettings {
    ImapSmtpSettings {
        imap: h.imap_endpoint(),
        smtp: h.smtp_endpoint(),
        auth: PasswordAuth {
            auth_type: PasswordAuthType::Password,
            username: USER.to_owned(),
            smtp_username: None,
            imap_username_fallback: None,
            password: PASSWORD.to_owned(),
        },
        allow_private_network,
        extra_ca_pem: Some(h.pki.ca_cert_pem.clone()),
    }
}

#[tokio::test]
async fn connection_test_reports_every_step_with_tls_and_sends_nothing() {
    let h = harness!(Profile {
        smtp_mode: TlsMode::Starttls,
        ..Profile::full()
    });
    let result = h
        .factory
        .test_connection(&settings(&h, true), &cancel())
        .await
        .unwrap();
    assert!(result.ok, "{result:?}");
    assert_eq!(
        result.steps.iter().map(|s| s.name).collect::<Vec<_>>(),
        [
            AccountTestStepName::Resolve,
            AccountTestStepName::ImapConnect,
            AccountTestStepName::ImapAuth,
            AccountTestStepName::ImapCapabilities,
            AccountTestStepName::SmtpConnect,
            AccountTestStepName::SmtpAuth,
        ]
    );
    for step in &result.steps[1..] {
        let tls = step.tls.as_ref().unwrap();
        assert_eq!(tls.protocol, "TLSv1.3");
        assert_eq!(tls.key_exchange_group.as_deref(), Some("X25519MLKEM768"));
        assert!(tls.post_quantum);
    }
    assert!(result.capabilities.unwrap().r#move);
    assert!(h.sent_envelopes().await.is_empty());
    let smtp_auth = h.fakes.smtp_auth_log(&h.smtp).await.unwrap();
    assert_eq!(smtp_auth.len(), 1);
    assert!(smtp_auth[0].success && smtp_auth[0].secure);
    h.finish().await;
}

#[tokio::test]
async fn connection_test_pinpoints_the_failing_step() {
    let h = harness!(Profile {
        certificate: CertVariant::WrongHostname,
        ..Profile::full()
    });
    let result = h
        .factory
        .run_test(&settings(&h, true), None, &cancel())
        .await;
    assert!(!result.ok);
    for name in [
        AccountTestStepName::ImapConnect,
        AccountTestStepName::SmtpConnect,
    ] {
        let step = result.steps.iter().find(|s| s.name == name).unwrap();
        assert!(!step.ok);
        assert_eq!(step.error_category, Some(ErrorCategory::Tls));
    }
    h.finish().await;

    let h = harness!(Profile::full());
    let mut s = settings(&h, true);
    s.auth.password = "nope".to_owned();
    let result = h.factory.run_test(&s, None, &cancel()).await;
    let step = |n| result.steps.iter().find(|s| s.name == n).unwrap();
    assert!(step(AccountTestStepName::ImapConnect).ok);
    assert_eq!(
        step(AccountTestStepName::ImapAuth).error_category,
        Some(ErrorCategory::Auth)
    );
    assert!(step(AccountTestStepName::ImapAuth).tls.is_some());
    assert_eq!(
        step(AccountTestStepName::SmtpAuth).error_category,
        Some(ErrorCategory::Auth)
    );

    let result = h
        .factory
        .run_test(&settings(&h, false), None, &cancel())
        .await;
    assert_eq!(result.steps.len(), 1);
    assert_eq!(result.steps[0].name, AccountTestStepName::Resolve);
    assert_eq!(
        result.steps[0].error_category,
        Some(ErrorCategory::Permanent)
    );
    assert_eq!(
        h.fakes.imap_stats(&h.imap).await.unwrap().connection_count,
        1
    );
    h.finish().await;
}
