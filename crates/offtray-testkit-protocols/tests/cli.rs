//! The client against the real CLI: every method answers with the typed shape.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::assert_is_empty,
    clippy::too_many_lines
)]

use offtray_testkit_protocols::{
    CertVariant, Fault, FaultAction, FlagMode, ImapStartRequest, PkiRequest, RcptFault, SmtpFaults,
    SmtpReply, SmtpStartRequest, SyntheticMessage, TlsSpec, fakes_or_skip,
};

#[tokio::test]
async fn every_method_round_trips() {
    let fakes = fakes_or_skip!();
    let version = fakes.version().await.unwrap();
    assert_eq!(version.protocol_version, 1);
    let methods = fakes.methods().await.unwrap();
    assert!(methods.iter().any(|m| m == "imap.injectFault"));

    let pki = fakes.pki_create(&PkiRequest::new()).await.unwrap();
    assert!(pki.ca_cert_pem.contains("BEGIN CERTIFICATE"));
    let expired = fakes
        .pki_create(&PkiRequest::new().variant(CertVariant::Expired))
        .await
        .unwrap();
    assert_eq!(expired.variant, CertVariant::Expired);

    let imap = fakes
        .imap_start(&ImapStartRequest::new(TlsSpec::implicit(&pki)).disable(&["MOVE"]))
        .await
        .unwrap();
    assert!(!imap.capabilities.iter().any(|c| c == "MOVE"));
    let raw = SyntheticMessage::new("hello")
        .message_id("<a@example.test>")
        .to_bytes();
    let added = fakes
        .imap_add_message(&imap, "INBOX", &raw, &["\\Seen"], Some(1_780_272_000_000))
        .await
        .unwrap();
    assert_eq!(added.uid, 1);
    assert!(
        fakes
            .imap_set_flags(&imap, "INBOX", 1, &["\\Flagged"], FlagMode::Add)
            .await
            .unwrap()
    );
    let messages = fakes.imap_messages(&imap, "INBOX", true).await.unwrap();
    assert_eq!(messages.messages.len(), 1);
    assert!(messages.messages[0].has_flag("\\Flagged"));
    assert_eq!(messages.messages[0].raw().unwrap(), raw);
    fakes
        .imap_create_folder(&imap, "Projects", None, true)
        .await
        .unwrap();
    fakes
        .imap_rename_folder(&imap, "Projects", "Projects 2026")
        .await
        .unwrap();
    fakes
        .imap_delete_folder(&imap, "Projects 2026")
        .await
        .unwrap();
    let uv = fakes.imap_bump_uid_validity(&imap, "INBOX").await.unwrap();
    assert!(uv > added.uid_validity);
    assert!(fakes.imap_remove_message(&imap, "INBOX", 1).await.unwrap());
    let caps = fakes
        .imap_enable_capability(&imap, &["MOVE"])
        .await
        .unwrap();
    assert!(caps.iter().any(|c| c == "MOVE"));
    let caps = fakes
        .imap_disable_capability(&imap, &["IDLE"])
        .await
        .unwrap();
    assert!(!caps.iter().any(|c| c == "IDLE"));
    fakes
        .imap_set_capabilities(&imap, &["IMAP4rev1", "AUTH=PLAIN"])
        .await
        .unwrap();
    fakes
        .imap_set_password(&imap, "other@example.test", "pw")
        .await
        .unwrap();
    fakes.imap_set_response_delay(&imap, 0).await.unwrap();
    let fault = fakes
        .imap_inject_fault(
            &imap,
            &Fault::new("UID FETCH", FaultAction::Throttle).times(2),
        )
        .await
        .unwrap();
    assert!(fakes.imap_remove_fault(&imap, &fault).await.unwrap());
    assert_eq!(fakes.imap_fail_auth(&imap, None).await.unwrap().len(), 2);
    fakes.imap_clear_faults(&imap).await.unwrap();
    assert!(
        fakes
            .imap_command_log(&imap, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        fakes
            .imap_flag_setting_fetches(&imap)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(fakes.imap_global_expunges(&imap).await.unwrap().is_empty());
    assert!(fakes.imap_seen_by_fetch(&imap).await.unwrap().is_empty());
    assert!(fakes.imap_auth_log(&imap).await.unwrap().is_empty());
    fakes.imap_clear_logs(&imap).await.unwrap();
    assert_eq!(fakes.imap_stats(&imap).await.unwrap().connection_count, 0);
    assert!(
        fakes
            .imap_folders(&imap)
            .await
            .unwrap()
            .iter()
            .any(|f| f.path == "Sent")
    );
    fakes.imap_drop_connections(&imap).await.unwrap();

    let smtp = fakes
        .smtp_start(&SmtpStartRequest::new(TlsSpec::starttls(&pki)))
        .await
        .unwrap();
    fakes
        .smtp_set_faults(
            &smtp,
            &SmtpFaults {
                rcpt_to: Some(RcptFault {
                    reply: SmtpReply::code(550),
                    addresses: Some(vec!["hidden@example.test".to_owned()]),
                    address_contains: None,
                }),
                drop_after_data: Some(true),
                ..SmtpFaults::default()
            },
        )
        .await
        .unwrap();
    fakes.smtp_clear_faults(&smtp).await.unwrap();
    assert!(fakes.smtp_messages(&smtp, true).await.unwrap().is_empty());
    assert!(fakes.smtp_auth_log(&smtp).await.unwrap().is_empty());
    fakes.smtp_clear_logs(&smtp).await.unwrap();
    assert_eq!(fakes.smtp_stats(&smtp).await.unwrap().message_count, 0);
    fakes.smtp_drop_connections(&smtp).await.unwrap();
    fakes.smtp_stop(&smtp).await.unwrap();
    fakes.imap_stop(&imap).await.unwrap();

    let unknown = fakes.imap_stats(&imap).await.unwrap_err();
    assert_eq!(unknown.remote_code(), Some("not_found"));
    let stopped = fakes.reset().await.unwrap();
    assert_eq!(stopped.imap + stopped.smtp, 0);
    fakes.shutdown().await;
}
