//! Snapshots, restore with cursor continuity, and persistence through the
//! host's `AdapterStateStore` across a restart.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::{
    FixedClock, MemoryState, cancel, connected, context, demo_server, fresh, initial, now,
};
use offtray_contracts::Instant;
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{
    Envelope, MutableFlag, ProviderAdapter, ProviderMutation, SaveDraftRequest, SendRequest,
    SendStatus, SyncBatch, SyncRequest,
};
use offtray_provider_mock::{
    DatasetSpec, DeliverOptions, MockFactoryOptions, MockMailServer, MockProviderFactory, MockTime,
    Persona,
};
use offtray_testkit::conformance::{Mirror, pull_all};
use serde_json::json;

const MODELS: [MailboxModel; 2] = [MailboxModel::Labels, MailboxModel::Folders];

async fn drain(p: &dyn ProviderAdapter, cursor: Option<String>) -> Vec<SyncBatch> {
    pull_all(p, cursor, 50, None, &cancel()).await.unwrap()
}

#[tokio::test]
async fn snapshot_restores_identical_state_and_keeps_cursors_valid() {
    for model in MODELS {
        let a = demo_server(Persona::Personal, model);
        assert!(
            a.snapshot().len() < 5000,
            "fresh snapshot is {} chars",
            a.snapshot().len()
        );
        let pa = connected(&a).await;
        let mut mirror = Mirror::new();
        initial(&pa, &mut mirror, 50).await;
        let cursor_before = mirror.cursor.clone();
        let inbox = a.role_key(MailboxRole::Inbox).unwrap();
        let inbox_keys: Vec<String> = mirror
            .messages
            .values()
            .filter(|m| m.mailbox_keys.contains(&inbox))
            .map(|m| m.key.clone())
            .collect();
        pa.mutate(
            &ProviderMutation::Archive {
                keys: vec![inbox_keys[0].clone()],
            },
            &cancel(),
        )
        .await
        .unwrap();
        pa.mutate(
            &ProviderMutation::SetFlags {
                keys: vec![inbox_keys[1].clone()],
                add: vec![MutableFlag::Flagged, MutableFlag::Seen],
                remove: vec![],
            },
            &cancel(),
        )
        .await
        .unwrap();
        a.deliver(fresh("snap-delivered"), &DeliverOptions::default())
            .unwrap();
        let draft = pa
            .save_draft(
                SaveDraftRequest {
                    raw: fresh("snap-draft"),
                    replace_key: None,
                },
                &cancel(),
            )
            .await
            .unwrap();
        let identity = a.list_identities().into_iter().next().unwrap();
        let sent = pa
            .send(
                SendRequest {
                    raw: fresh("snap-sent"),
                    envelope: Envelope {
                        from: identity.address.clone(),
                        to: vec!["friend@mock-test.example".into()],
                    },
                    identity_key: identity.key.clone(),
                    draft_key: None,
                    message_id: "<snap-sent@mock-test.example>".into(),
                },
                &cancel(),
            )
            .await
            .unwrap();
        assert_eq!(sent.status, SendStatus::Accepted);
        let user = a.mailbox_key_by_name("Travel").unwrap();
        a.rename_mailbox(&user, "Renamed").unwrap();
        a.create_mailbox("Created", None).unwrap();
        a.expunge(&[inbox_keys[2].clone()]);
        if model == MailboxModel::Folders {
            a.reset_mailbox(&inbox).unwrap();
        }

        let snapshot = a.snapshot();
        let b = demo_server(Persona::Personal, model);
        b.restore(&snapshot).unwrap();
        assert_eq!(b.all_messages(), a.all_messages());
        assert_eq!(b.list_mailboxes(), a.list_mailboxes());
        assert_eq!(b.sent_log(), a.sent_log());
        assert_eq!(b.head(), a.head());
        let delivered = b.find_keys_by_message_id("<snap-delivered@mock-test.example>");
        assert_eq!(delivered.len(), 1);
        assert!(String::from_utf8_lossy(&b.raw(&delivered[0]).unwrap()).contains("snap-delivered"));
        assert!(b.message(&draft.key).is_some());
        // The cursor issued before the snapshot resumes identically on both.
        let pb = connected(&b).await;
        let from_a = drain(&pa, cursor_before.clone()).await;
        let from_b = drain(&pb, cursor_before).await;
        assert_eq!(from_a, from_b);
        assert!(from_a.iter().map(|x| x.changes.len()).sum::<usize>() > 3);
        // The restored server's snapshot round-trips.
        assert_eq!(b.snapshot(), snapshot);
    }
}

#[tokio::test]
async fn restore_reanchors_the_dataset_and_refuses_foreign_snapshots() {
    let a = demo_server(Persona::Work, MailboxModel::Labels);
    let pa = connected(&a).await;
    let mut mirror = Mirror::new();
    initial(&pa, &mut mirror, 50).await;
    // A server built three weeks later adopts the snapshot's anchor.
    let later = MockMailServer::builder()
        .dataset(DatasetSpec::Demo(Persona::Work))
        .time(MockTime::virtual_at(
            Instant::from_millis(now().as_millis() + 21 * 86_400_000).unwrap(),
        ))
        .build()
        .unwrap();
    assert_ne!(later.anchor(), a.anchor());
    later.restore(&a.snapshot()).unwrap();
    assert_eq!(later.anchor(), a.anchor());
    assert_eq!(later.all_messages(), a.all_messages());
    let pl = connected(&later).await;
    let resumed = drain(&pl, mirror.cursor.clone()).await;
    assert!(resumed.iter().all(|b| b.changes.is_empty()));

    let folders = demo_server(Persona::Work, MailboxModel::Folders);
    let other_persona = demo_server(Persona::Personal, MailboxModel::Labels);
    let large = MockMailServer::builder()
        .dataset(DatasetSpec::Large {
            persona: Persona::Work,
            count: 10,
        })
        .build()
        .unwrap();
    for target in [&folders, &other_persona, &large] {
        let err = target.restore(&a.snapshot()).unwrap_err();
        assert!(err.to_string().contains("different"), "{err}");
    }
    for bad in [
        "",
        "{not json",
        "mocksnap1.!!!",
        "mocksnap1.AAAA",
        "mocksnap2.eJw=",
    ] {
        assert!(a.restore(bad).is_err(), "{bad:?}");
    }
    // Still intact after refusals.
    assert_eq!(later.all_messages(), a.all_messages());
}

fn factory(debounce: Duration) -> MockProviderFactory {
    MockProviderFactory::new(MockFactoryOptions {
        persist_debounce: debounce,
        ..MockFactoryOptions::default()
    })
}

fn config(model: &str) -> serde_json::Value {
    json!({ "dataset": "demo", "persona": "personal", "model": model, "seed": "offtray-demo-v1" })
}

#[tokio::test]
async fn a_demo_account_survives_a_restart_with_valid_cursors() {
    for model in ["labels", "folders"] {
        let state = Arc::new(MemoryState::default());
        let clock = Arc::new(FixedClock(Mutex::new(now())));
        let f = factory(Duration::from_secs(3600));
        let a = f
            .create_mock(&context(config(model), Arc::clone(&state), clock.clone()))
            .unwrap();
        a.connect(&cancel()).await.unwrap();
        assert_eq!(state.saves(), 1, "the anchor is persisted on first connect");
        let mut mirror = Mirror::new();
        initial(&*a, &mut mirror, 50).await;
        let inbox = a.server().role_key(MailboxRole::Inbox).unwrap();
        let key = mirror
            .messages
            .values()
            .find(|m| m.mailbox_keys.contains(&inbox))
            .unwrap()
            .key
            .clone();
        a.mutate(&ProviderMutation::Archive { keys: vec![key] }, &cancel())
            .await
            .unwrap();
        a.server()
            .deliver(fresh("persisted"), &DeliverOptions::default())
            .unwrap();
        let cursor = mirror.cursor.clone();
        let truth = a.server().all_messages();
        a.disconnect(&cancel()).await;
        assert_eq!(state.saves(), 2, "saved on disconnect");
        drop(a);

        // Restart ten days later: the dataset keeps its anchor.
        *clock.0.lock().unwrap() =
            Instant::from_millis(now().as_millis() + 10 * 86_400_000).unwrap();
        let b = f
            .create_mock(&context(config(model), Arc::clone(&state), clock.clone()))
            .unwrap();
        b.connect(&cancel()).await.unwrap();
        assert_eq!(b.server().all_messages(), truth);
        let resumed = pull_all(&*b, cursor, 50, None, &cancel()).await.unwrap();
        let ids: Vec<String> = offtray_testkit::conformance::upsert_ids(&resumed);
        assert!(ids.contains(&"<persisted@mock-test.example>".to_owned()));
        b.disconnect(&cancel()).await;
        assert_eq!(state.saves(), 2, "nothing changed, nothing saved");
    }
}

#[tokio::test]
async fn changes_are_saved_after_a_quiet_period_while_connected() {
    let state = Arc::new(MemoryState::default());
    let clock = Arc::new(FixedClock(Mutex::new(now())));
    let f = factory(Duration::from_millis(40));
    let a = f
        .create_mock(&context(config("labels"), Arc::clone(&state), clock))
        .unwrap();
    a.connect(&cancel()).await.unwrap();
    assert_eq!(state.saves(), 1);
    for i in 0..5 {
        a.server()
            .deliver(fresh(&format!("burst-{i}")), &DeliverOptions::default())
            .unwrap();
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(state.saves(), 2, "a burst of changes is saved once");
    let saved = state.value.lock().unwrap().clone().unwrap();
    let probe = demo_server(Persona::Personal, MailboxModel::Labels);
    probe.restore(&saved).unwrap();
    assert_eq!(
        probe
            .find_keys_by_message_id("<burst-4@mock-test.example>")
            .len(),
        1
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(state.saves(), 2, "idle: no further saves");
    a.disconnect(&cancel()).await;
    assert_eq!(state.saves(), 2);
}

#[tokio::test]
async fn an_unreadable_saved_state_starts_fresh() {
    let state = Arc::new(MemoryState::default());
    *state.value.lock().unwrap() = Some("mocksnap1.garbage".into());
    let clock = Arc::new(FixedClock(Mutex::new(now())));
    let a = factory(Duration::from_secs(1))
        .create_mock(&context(config("labels"), Arc::clone(&state), clock))
        .unwrap();
    a.connect(&cancel()).await.unwrap();
    assert_eq!(state.saves(), 1);
    assert!(state.value.lock().unwrap().as_deref().unwrap().len() > 20);
    let batch = a
        .sync(
            SyncRequest {
                cursor: None,
                since: None,
                batch_size: 500,
            },
            &cancel(),
        )
        .await
        .unwrap();
    assert!(batch.changes.len() > 10);
    a.disconnect(&cancel()).await;
}
