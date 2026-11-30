//! Authentication tables (sessions, passkeys, recovery codes, one-time
//! codes, owner enrolment) and settings (host config, preferences,
//! security events).
#![allow(
    // Test code: panics are the failure mechanism, and test data is verbose.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::assert_is_empty,
    clippy::struct_excessive_bools,
    clippy::let_unit_value,
    clippy::ignored_unit_patterns,
    clippy::duration_suboptimal_units,
    clippy::case_sensitive_file_extension_comparisons
)]

mod common;

use common::{DAY, HOUR, at, open_test_store};
use offtray_contracts::api::{DeviceKind, UpdateHostConfig};
use offtray_contracts::domain::{PreferencesPatch, Theme};
use offtray_storage::StorageError;
use offtray_storage::repos::auth::{
    CodePurpose, CodeVerification, NewOneTimeCode, NewPasskey, NewSession,
};

fn hash(tag: u8) -> Vec<u8> {
    vec![tag; 48]
}

fn session(tag: u8, expires: i64) -> NewSession {
    NewSession {
        token_hash: hash(tag),
        csrf_secret: vec![tag ^ 0xff; 32],
        kind: DeviceKind::Browser,
        device_name: format!("Device {tag}"),
        expires_at: at(expires),
    }
}

#[tokio::test]
async fn sessions_store_hashes_only_and_support_the_session_lifecycle() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    assert!(!t.r(|rx| rx.owner().enrolled()).await);
    let (s1, s2) = t
        .w(move |tx| {
            let s1 = tx.sessions().insert(&session(1, now + 100))?;
            let s2 = tx.sessions().insert(&session(2, now + DAY))?;
            // A raw token (wrong size) is refused.
            let mut bad = session(3, now + DAY);
            bad.token_hash = b"short-token".to_vec();
            assert!(matches!(
                tx.sessions().insert(&bad),
                Err(StorageError::Validation(_))
            ));
            // A duplicate token hash is refused by the unique index.
            assert!(
                tx.savepoint(|tx| tx.sessions().insert(&session(1, now + 1)))
                    .is_err()
            );
            Ok((s1, s2))
        })
        .await;
    assert!(t.r(|rx| rx.owner().enrolled()).await);
    assert!(!format!("{s1:?}").contains("token_hash"));
    let (a1, b2) = (s1.id.clone(), s2.id.clone());
    t.r(move |rx| {
        let found = rx.sessions().find_by_token_hash(&hash(1))?.unwrap();
        assert_eq!(found.id, a1);
        assert_eq!(found.csrf_secret, vec![0xfe; 32]);
        assert!(found.is_active(rx.now()));
        assert!(rx.sessions().find_by_token_hash(&hash(9))?.is_none());
        let dev = found.to_device_session(Some(&a1));
        assert!(dev.current);
        assert_eq!(rx.sessions().list_active()?.len(), 2);
        let _ = b2;
        Ok(())
    })
    .await;
    t.clock.advance(50);
    let a1 = s1.id.clone();
    t.w(move |tx| {
        assert!(tx.sessions().touch(&a1, None)?);
        Ok(())
    })
    .await;
    let a1 = s1.id.clone();
    assert_eq!(
        t.r(move |rx| rx.sessions().get(&a1))
            .await
            .unwrap()
            .last_seen_at,
        at(now + 50)
    );
    t.clock.advance(100); // s1 expired
    let (a1, b2) = (s1.id.clone(), s2.id.clone());
    t.w(move |tx| {
        assert_eq!(tx.sessions().list_active()?.len(), 1);
        assert!(tx.sessions().revoke(&b2)?);
        assert!(!tx.sessions().revoke(&b2)?);
        assert!(!tx.sessions().touch(&b2, None)?); // revoked sessions stay revoked
        assert_eq!(tx.sessions().delete_inactive()?, 2);
        assert!(tx.sessions().get(&a1)?.is_none());
        let s3 = tx
            .sessions()
            .insert(&session(3, tx.now().as_millis() + DAY))?;
        let s4 = tx
            .sessions()
            .insert(&session(4, tx.now().as_millis() + DAY))?;
        assert_eq!(tx.sessions().revoke_all(Some(&s4.id))?, 1);
        assert!(!tx.sessions().get(&s3.id)?.unwrap().is_active(tx.now()));
        Ok(())
    })
    .await;
    // Revoking everything does not reset enrolment.
    assert!(t.r(|rx| rx.owner().enrolled()).await);
}

#[tokio::test]
async fn passkeys_register_once_and_record_use() {
    let t = open_test_store().await;
    t.w(|tx| {
        let p = tx.passkeys().insert(&NewPasskey {
            credential_id: vec![1, 2, 3],
            credential: b"cred-v1".to_vec(),
            name: "Laptop".into(),
        })?;
        assert!(matches!(
            tx.passkeys().insert(&NewPasskey {
                credential_id: vec![1, 2, 3],
                credential: b"x".to_vec(),
                name: "Again".into()
            }),
            Err(StorageError::Validation(_))
        ));
        assert!(matches!(
            tx.passkeys().insert(&NewPasskey {
                credential_id: vec![9],
                credential: b"x".to_vec(),
                name: String::new()
            }),
            Err(StorageError::Validation(_))
        ));
        assert!(tx.owner().enrolled()?);
        assert!(tx.passkeys().record_use(&[1, 2, 3], b"cred-v2")?);
        let got = tx.passkeys().by_credential_id(&[1, 2, 3])?.unwrap();
        assert_eq!(got.credential, b"cred-v2");
        assert!(got.last_used_at.is_some());
        assert_eq!(got.to_api().id, p.id);
        assert!(!format!("{got:?}").contains("cred-v2"));
        assert!(tx.passkeys().rename(&p.id, "Work laptop")?);
        assert_eq!(tx.passkeys().list()?[0].name, "Work laptop");
        assert_eq!(tx.passkeys().count()?, 1);
        assert!(tx.passkeys().delete(&p.id)?);
        assert_eq!(tx.passkeys().delete_all()?, 0);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn recovery_codes_are_single_use_and_replaced_as_a_set() {
    let t = open_test_store().await;
    t.w(|tx| {
        assert_eq!(tx.recovery_codes().status()?.remaining, 0);
        let g1 = tx.recovery_codes().replace(&[hash(1), hash(2), hash(3)])?;
        assert_eq!(tx.recovery_codes().status()?.remaining, 3);
        assert!(tx.recovery_codes().consume(&hash(2))?);
        assert!(!tx.recovery_codes().consume(&hash(2))?); // single use
        assert!(!tx.recovery_codes().consume(&hash(9))?);
        assert_eq!(tx.recovery_codes().status()?.remaining, 2);
        let g2 = tx.recovery_codes().replace(&[hash(4), hash(5)])?;
        assert_eq!(g2, g1 + 1);
        assert!(!tx.recovery_codes().consume(&hash(1))?); // the old set is gone
        assert!(tx.recovery_codes().consume(&hash(4))?);
        let st = tx.recovery_codes().status()?;
        assert_eq!(st.remaining, 1);
        assert_eq!(st.generated_at, Some(tx.now()));
        assert!(tx.recovery_codes().replace(&[]).is_err());
        assert!(tx.recovery_codes().consume(b"raw code").is_err());
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn one_time_codes_are_single_use_expire_and_burn_after_failed_attempts() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    t.w(move |tx| {
        let code = |tag: u8, purpose: CodePurpose, max: u32| NewOneTimeCode {
            purpose,
            code_hash: hash(tag),
            expires_at: at(now + HOUR),
            max_attempts: max,
            created_by_session: None,
        };
        // Owner setup: single use.
        tx.one_time_codes()
            .insert(&code(1, CodePurpose::OwnerSetup, 5))?;
        assert_eq!(
            tx.one_time_codes().active_count(CodePurpose::OwnerSetup)?,
            1
        );
        assert!(matches!(
            tx.one_time_codes()
                .verify(CodePurpose::OwnerSetup, &hash(1))?,
            CodeVerification::Accepted { .. }
        ));
        assert_eq!(
            tx.one_time_codes()
                .verify(CodePurpose::OwnerSetup, &hash(1))?,
            CodeVerification::AlreadyUsed
        );
        // The purpose must match.
        tx.one_time_codes()
            .insert(&code(2, CodePurpose::Pairing, 3))?;
        assert_eq!(
            tx.one_time_codes()
                .verify(CodePurpose::OwnerSetup, &hash(2))?,
            CodeVerification::Rejected
        );
        // Failed guesses count against every active code of the purpose and burn it.
        assert_eq!(
            tx.one_time_codes().verify(CodePurpose::Pairing, &hash(7))?,
            CodeVerification::Rejected
        );
        assert_eq!(
            tx.one_time_codes().verify(CodePurpose::Pairing, &hash(8))?,
            CodeVerification::Rejected
        );
        assert_eq!(tx.one_time_codes().active_count(CodePurpose::Pairing)?, 1);
        assert_eq!(
            tx.one_time_codes().verify(CodePurpose::Pairing, &hash(9))?,
            CodeVerification::Rejected
        );
        assert_eq!(tx.one_time_codes().active_count(CodePurpose::Pairing)?, 0);
        assert_eq!(
            tx.one_time_codes().verify(CodePurpose::Pairing, &hash(2))?,
            CodeVerification::Exhausted
        );
        // A new owner-setup code replaces an unused one.
        tx.one_time_codes()
            .insert(&code(3, CodePurpose::OwnerSetup, 5))?;
        tx.one_time_codes()
            .insert(&code(4, CodePurpose::OwnerSetup, 5))?;
        assert_eq!(
            tx.one_time_codes()
                .verify(CodePurpose::OwnerSetup, &hash(3))?,
            CodeVerification::Rejected
        );
        assert!(matches!(
            tx.one_time_codes()
                .verify(CodePurpose::OwnerSetup, &hash(4))?,
            CodeVerification::Accepted { .. }
        ));
        tx.one_time_codes()
            .insert(&code(5, CodePurpose::Pairing, 5))?;
        Ok(())
    })
    .await;
    t.clock.advance(HOUR);
    t.w(|tx| {
        assert_eq!(
            tx.one_time_codes().verify(CodePurpose::Pairing, &hash(5))?,
            CodeVerification::Expired
        );
        assert!(tx.one_time_codes().delete_inactive()? >= 3);
        assert!(
            tx.one_time_codes()
                .verify(CodePurpose::Pairing, b"raw")
                .is_err()
        );
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn host_config_preferences_and_security_events() {
    let t = open_test_store().await;
    t.w(|tx| {
        let empty = tx.host_config().get()?;
        assert!(empty.origins.is_empty() && empty.relying_party_id.is_none());
        let cfg = UpdateHostConfig {
            origins: vec!["https://mail.example.ts.net".into()],
            relying_party_id: Some("mail.example.ts.net".into()),
        };
        tx.host_config().set(&cfg)?;
        assert_eq!(tx.host_config().get()?, cfg);
        let too_many = UpdateHostConfig {
            origins: (0..9)
                .map(|i| format!("https://h{i}.example.com"))
                .collect(),
            relying_party_id: None,
        };
        assert!(matches!(
            tx.host_config().set(&too_many),
            Err(StorageError::Validation(_))
        ));

        assert_eq!(tx.preferences().get()?.theme, Theme::System);
        let p = tx.preferences().patch(PreferencesPatch {
            theme: Some(Theme::Dark),
            undo_send_seconds: Some(20),
            ..PreferencesPatch::default()
        })?;
        assert_eq!((p.theme, p.undo_send_seconds), (Theme::Dark, 20));
        assert!(matches!(
            tx.preferences().patch(PreferencesPatch {
                undo_send_seconds: Some(200),
                ..PreferencesPatch::default()
            }),
            Err(StorageError::Validation(_))
        ));
        assert_eq!(tx.preferences().get()?.undo_send_seconds, 20);

        let mut detail = serde_json::Map::new();
        detail.insert("reason".into(), serde_json::Value::String("x".repeat(1000)));
        detail.insert("n".into(), serde_json::json!(1));
        tx.security_events()
            .append("bootstrap_failed", None, None, &detail)?;
        let events = tx.security_events().list(10, None)?;
        assert_eq!(events[0].kind, "bootstrap_failed");
        assert_eq!(events[0].detail["reason"].as_str().unwrap().len(), 200);
        assert!(matches!(
            tx.security_events().append("Bad Type", None, None, &detail),
            Err(StorageError::Validation(_))
        ));
        let mut nested = serde_json::Map::new();
        nested.insert("x".into(), serde_json::json!({ "y": 1 }));
        assert!(
            tx.security_events()
                .append("ok_type", None, None, &nested)
                .is_err()
        );
        Ok(())
    })
    .await;
}
