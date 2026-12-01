//! Desktop host mode: badge, activity and notifications from engine events,
//! honouring the notification preferences.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use common::FakeEngine;
use offtray_contracts::domain::{NotificationPreferences, PreferencesPatch, QuietHours};
use offtray_contracts::events::ServerEvent;
use offtray_contracts::provider::Clock;
use offtray_ipc::{ActivityState, ServerToShell};
use offtray_security::clock::ManualClock;
use offtray_server::notifier::Notifier;
use offtray_storage::{Key256, OpenOptions, Store, StoreKeys};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

async fn store(clock: Arc<dyn Clock>) -> (Store, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let keys = StoreKeys::new(
        Key256::from_bytes(&common::random_key()).unwrap(),
        Key256::from_bytes(&common::random_key()).unwrap(),
    )
    .unwrap();
    let s = Store::open(OpenOptions::new(dir.path().join("d"), keys).clock(clock))
        .await
        .unwrap();
    (s, dir)
}

async fn next(rx: &mut mpsc::Receiver<ServerToShell>, wait: Duration) -> Option<ServerToShell> {
    tokio::time::timeout(wait, rx.recv()).await.ok().flatten()
}

async fn notifications(rx: &mut mpsc::Receiver<ServerToShell>) -> Vec<(String, String)> {
    let mut out = Vec::new();
    while let Some(m) = next(rx, Duration::from_millis(300)).await {
        if let ServerToShell::Notify(n) = m {
            out.push((n.title.as_str().to_owned(), n.body.as_str().to_owned()));
        }
    }
    out
}

#[tokio::test]
async fn badge_activity_and_notifications() {
    let manual = Arc::new(ManualClock::at_test_epoch()); // 2026-01-01T00:00Z
    let clock: Arc<dyn Clock> = manual.clone();
    let (store, _dir) = store(Arc::clone(&clock)).await;
    let seed = common::seed(&store).await;
    let engine = Arc::new(FakeEngine::new(store.clone()));
    *engine.unread.lock().unwrap() = 3;
    let (tx, mut rx) = mpsc::channel(64);
    let shutdown = CancellationToken::new();
    let task = tokio::spawn(
        Notifier {
            engine: engine.clone(),
            store: store.clone(),
            clock: Arc::clone(&clock),
            out: tx,
            shutdown: shutdown.clone(),
        }
        .run(),
    );
    // Initial activity and badge.
    let mut first = Vec::new();
    for _ in 0..2 {
        first.push(next(&mut rx, Duration::from_secs(2)).await.unwrap());
    }
    assert!(
        first
            .iter()
            .any(|m| matches!(m, ServerToShell::Activity(_)))
    );
    assert!(
        first
            .iter()
            .any(|m| matches!(m, ServerToShell::Badge(b) if b.count == 3))
    );

    let new_mail = || ServerEvent::NewMail {
        account_id: seed.account_a.clone(),
        count: 1,
    };
    // Off by default: no notification; the badge follows (debounced).
    *engine.unread.lock().unwrap() = 4;
    engine.events.send(new_mail()).unwrap();
    let mut saw_badge = false;
    while let Some(m) = next(&mut rx, Duration::from_secs(3)).await {
        assert!(
            !matches!(m, ServerToShell::Notify(_)),
            "notifications are off by default"
        );
        if let ServerToShell::Badge(b) = m {
            assert_eq!(b.count, 4);
            saw_badge = true;
            break;
        }
    }
    assert!(saw_badge);

    // On: a generic title, an empty body.
    let set = |n: NotificationPreferences| {
        let store = store.clone();
        async move {
            store
                .transaction(move |tx| {
                    tx.preferences().patch(PreferencesPatch {
                        notifications: Some(n),
                        ..PreferencesPatch::default()
                    })
                })
                .await
                .unwrap();
        }
    };
    set(NotificationPreferences {
        enabled: true,
        show_sender: false,
        quiet_hours: None,
    })
    .await;
    engine.events.send(new_mail()).unwrap();
    assert_eq!(
        notifications(&mut rx).await,
        [("New mail".to_owned(), String::new())]
    );

    // Rate: at most one per interval.
    engine.events.send(new_mail()).unwrap();
    assert_eq!(notifications(&mut rx).await, []);
    tokio::time::sleep(offtray_server::notifier::NOTIFY_INTERVAL).await;

    // Quiet hours (UTC by default; the clock says 00:00).
    set(NotificationPreferences {
        enabled: true,
        show_sender: true,
        quiet_hours: Some(QuietHours { start: 22, end: 7 }),
    })
    .await;
    engine.events.send(new_mail()).unwrap();
    assert_eq!(notifications(&mut rx).await, []);

    // showSender: the newest unread sender's name, never a subject.
    manual.advance(Duration::from_hours(12));
    engine.events.send(new_mail()).unwrap();
    let got = notifications(&mut rx).await;
    assert_eq!(
        got,
        [("New mail".to_owned(), "Synthetic Sender".to_owned())]
    );

    // Activity follows sync phases.
    let mut sync: offtray_contracts::domain::SyncState =
        common::engine::example::<offtray_contracts::domain::Account>("Account", 0).sync;
    sync.phase = offtray_contracts::domain::SyncPhase::AuthRequired;
    engine
        .events
        .send(ServerEvent::Sync {
            account_id: seed.account_a.clone(),
            sync,
        })
        .unwrap();
    let mut attention = false;
    while let Some(m) = next(&mut rx, Duration::from_secs(2)).await {
        if let ServerToShell::Activity(a) = m {
            attention = a.state == ActivityState::Attention;
            break;
        }
    }
    assert!(attention);
    shutdown.cancel();
    task.await.unwrap();
}
