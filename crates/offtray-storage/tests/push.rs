//! Web Push tables: one subscription per device session, the device
//! limit, endpoint moves, removal with the session (revocation trigger,
//! cascade on deletion, rotation), delivery bookkeeping, and the settings
//! row (preferences, VAPID public key).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{DAY, at, open_test_store};
use offtray_contracts::api::DeviceKind;
use offtray_contracts::domain::QuietHours;
use offtray_contracts::push::{PushPreferencesPatch, PushServiceName, default_push_preferences};
use offtray_contracts::{AccountId, SessionId};
use offtray_storage::StorageError;
use offtray_storage::repos::auth::NewSession;
use offtray_storage::repos::push::{NewPushSubscription, Registered};

fn session(tag: u8, now: i64) -> NewSession {
    NewSession {
        id: SessionId::new(format!("sess{tag}")).unwrap(),
        created_at: at(0),
        authenticated_at: at(0),
        token_hash: vec![tag; 48],
        csrf_secret: vec![tag; 32],
        kind: DeviceKind::Browser,
        device_name: format!("Device {tag}"),
        expires_at: at(now + DAY),
    }
}

fn sub(session: u8, endpoint: &str) -> NewPushSubscription {
    let mut p256dh = vec![4u8; 65];
    p256dh[1] = session;
    NewPushSubscription {
        session_id: SessionId::new(format!("sess{session}")).unwrap(),
        endpoint: format!("https://fcm.googleapis.com/fcm/send/{endpoint}"),
        service: PushServiceName::Google,
        p256dh,
        auth: vec![session; 16],
    }
}

fn stored(r: Registered) -> offtray_storage::repos::push::PushSubscriptionRecord {
    match r {
        Registered::Stored { record, .. } => record,
        Registered::Full => panic!("unexpectedly full"),
    }
}

#[tokio::test]
async fn one_subscription_per_session_and_a_total_limit() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    t.w(move |tx| {
        for tag in 1..=4 {
            tx.sessions().insert(&session(tag, now))?;
        }
        let a = stored(tx.push_subscriptions().register(&sub(1, "a"), 3)?);
        assert_eq!(a.session_id.as_str(), "sess1");
        assert_eq!(a.service, PushServiceName::Google);
        assert_eq!(a.failures, 0);
        assert!(a.last_success_at.is_none());
        // A new endpoint for the same session replaces the old one.
        let r = tx.push_subscriptions().register(&sub(1, "a2"), 3)?;
        let Registered::Stored {
            record: a2,
            replaced,
        } = r
        else {
            panic!()
        };
        assert_eq!(replaced, 1);
        assert!(tx.push_subscriptions().get(&a.id)?.is_none());
        assert_eq!(
            tx.push_subscriptions().for_session(&a2.session_id)?.len(),
            1
        );
        // The limit counts other sessions' subscriptions.
        stored(tx.push_subscriptions().register(&sub(2, "b"), 3)?);
        stored(tx.push_subscriptions().register(&sub(3, "c"), 3)?);
        assert_eq!(
            tx.push_subscriptions().register(&sub(4, "d"), 3)?,
            Registered::Full
        );
        // Re-registering inside a full table still works (replacement).
        stored(tx.push_subscriptions().register(&sub(3, "c2"), 3)?);
        assert_eq!(tx.push_subscriptions().count()?, 3);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn a_known_endpoint_moves_to_the_registering_session() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    t.w(move |tx| {
        tx.sessions().insert(&session(1, now))?;
        tx.sessions().insert(&session(2, now))?;
        let first = stored(tx.push_subscriptions().register(&sub(1, "same"), 20)?);
        tx.push_subscriptions().record_delivery(&first.id, false)?;
        let mut again = sub(2, "same");
        again.auth = vec![9; 16];
        let moved = stored(tx.push_subscriptions().register(&again, 20)?);
        assert_eq!(moved.id, first.id);
        assert_eq!(moved.session_id.as_str(), "sess2");
        assert_eq!(moved.auth, vec![9; 16]);
        assert_eq!(moved.failures, 0);
        assert_eq!(tx.push_subscriptions().count()?, 1);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn subscriptions_go_with_their_session() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    t.w(move |tx| {
        for tag in 1..=5 {
            tx.sessions().insert(&session(tag, now))?;
            stored(
                tx.push_subscriptions()
                    .register(&sub(tag, &format!("e{tag}")), 20)?,
            );
        }
        // Revocation (logout, device removal) removes them at once.
        tx.sessions().revoke(&SessionId::new("sess1").unwrap())?;
        let gone = tx
            .push_subscriptions()
            .for_session(&SessionId::new("sess1").unwrap())?;
        assert_eq!(gone.len(), 0);
        // Revoke-all except one.
        tx.sessions()
            .revoke_all(Some(&SessionId::new("sess2").unwrap()))?;
        let left: Vec<String> = tx
            .push_subscriptions()
            .list()?
            .into_iter()
            .map(|s| s.session_id.into_inner())
            .collect();
        assert_eq!(left, ["sess2"]);
        Ok(())
    })
    .await;
    // Deleting a session row (pruning) cascades.
    t.clock.advance(2 * DAY);
    t.w(|tx| {
        tx.sessions().delete_inactive()?;
        assert_eq!(tx.push_subscriptions().count()?, 0);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn rotation_moves_subscriptions_before_the_old_session_is_revoked() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    t.w(move |tx| {
        tx.sessions().insert(&session(1, now))?;
        let s = stored(tx.push_subscriptions().register(&sub(1, "rot"), 20)?);
        tx.sessions().insert(&session(2, now))?;
        let old = SessionId::new("sess1").unwrap();
        let new = SessionId::new("sess2").unwrap();
        assert_eq!(tx.push_subscriptions().move_session(&old, &new)?, 1);
        tx.sessions().revoke(&old)?;
        let kept = tx.push_subscriptions().get(&s.id)?.unwrap();
        assert_eq!(kept.session_id, new);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn refuses_inactive_sessions_and_bad_keys() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    t.w(move |tx| {
        tx.sessions().insert(&session(1, now))?;
        tx.sessions().revoke(&SessionId::new("sess1").unwrap())?;
        assert!(matches!(
            tx.push_subscriptions().register(&sub(1, "x"), 20),
            Err(StorageError::NotFound(_))
        ));
        assert!(matches!(
            tx.push_subscriptions().register(&sub(9, "x"), 20),
            Err(StorageError::NotFound(_))
        ));
        tx.sessions().insert(&session(2, now))?;
        let mut bad = sub(2, "x");
        bad.p256dh.pop();
        assert!(matches!(
            tx.push_subscriptions().register(&bad, 20),
            Err(StorageError::Validation(_))
        ));
        let mut long = sub(2, "x");
        long.endpoint = format!("https://fcm.googleapis.com/{}", "a".repeat(2048));
        assert!(matches!(
            tx.push_subscriptions().register(&long, 20),
            Err(StorageError::Validation(_))
        ));
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn delivery_bookkeeping_and_debug_redaction() {
    let t = open_test_store().await;
    let now = t.clock.ms();
    let s = t
        .w(move |tx| {
            tx.sessions().insert(&session(1, now))?;
            Ok(stored(
                tx.push_subscriptions()
                    .register(&sub(1, "secret-path"), 20)?,
            ))
        })
        .await;
    assert!(!format!("{s:?}").contains("secret-path"));
    let id = s.id.clone();
    let r = t
        .w(move |tx| {
            tx.push_subscriptions().record_delivery(&id, false)?;
            tx.push_subscriptions().record_delivery(&id, false)?;
            let failing = tx.push_subscriptions().get(&id)?.unwrap();
            assert_eq!(failing.failures, 2);
            assert!(failing.last_failure_at.is_some());
            tx.push_subscriptions().record_delivery(&id, true)?;
            Ok(tx.push_subscriptions().get(&id)?.unwrap())
        })
        .await;
    assert_eq!(r.failures, 0);
    assert_eq!(r.last_success_at, Some(at(now)));
    let id = s.id.clone();
    assert!(t.w(move |tx| tx.push_subscriptions().delete(&id)).await);
    let id = s.id.clone();
    assert!(!t.w(move |tx| tx.push_subscriptions().delete(&id)).await);
}

#[tokio::test]
async fn settings_row_holds_preferences_and_the_public_key_only() {
    let t = open_test_store().await;
    assert_eq!(
        t.r(|rx| rx.push_settings().preferences()).await,
        default_push_preferences()
    );
    assert_eq!(t.r(|rx| rx.push_settings().vapid_public_key()).await, None);
    let next = t
        .w(|tx| {
            tx.push_settings().patch_preferences(PushPreferencesPatch {
                include_count: Some(true),
                quiet_hours: Some(Some(QuietHours { start: 22, end: 7 })),
                muted_account_ids: Some(vec![AccountId::new("acct2").unwrap()]),
                ..PushPreferencesPatch::default()
            })
        })
        .await;
    assert!(next.include_count && next.enabled);
    assert_eq!(t.r(|rx| rx.push_settings().preferences()).await, next);
    // Invalid quiet hours are refused as a whole.
    let bad = t
        .store
        .transaction(|tx| {
            tx.push_settings().patch_preferences(PushPreferencesPatch {
                quiet_hours: Some(Some(QuietHours { start: 24, end: 7 })),
                ..PushPreferencesPatch::default()
            })
        })
        .await;
    assert!(matches!(bad, Err(StorageError::Validation(_))));
    t.w(|tx| tx.push_settings().set_vapid_public_key(Some("BPUBLIC")))
        .await;
    assert_eq!(
        t.r(|rx| rx.push_settings().vapid_public_key())
            .await
            .as_deref(),
        Some("BPUBLIC")
    );
    assert_eq!(t.r(|rx| rx.push_settings().preferences()).await, next);
    t.w(|tx| tx.push_settings().set_vapid_public_key(None))
        .await;
    assert_eq!(t.r(|rx| rx.push_settings().vapid_public_key()).await, None);
}
