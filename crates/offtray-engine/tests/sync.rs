//! Sync: initial and incremental in both models, resumability, atomic
//! batches, chaos delivery, reconciliation, mailbox resets, failures,
//! backoff, idle behaviour.
#![allow(
    // Test code: panics are the failure mechanism, and test data is verbose.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::many_single_char_names,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::assert_is_empty,
    clippy::cast_possible_truncation,
    clippy::cast_possible_wrap
)]

mod common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use offtray_contracts::api::{ActionType, CreateDraftRequest, ViewId};
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{DraftKind, MailboxRole, SyncPhase};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::events::ServerEvent;
use offtray_contracts::ids::AccountId;
use offtray_contracts::provider::{Clock, ProviderMessageFlags, ProviderMutation};
use offtray_provider_mock::{
    Chaos, DatasetSpec, DeliverOptions, FailureRule, Flag, MockMailServer, Operation, Persona,
};

async fn cursor(h: &Harness, id: &AccountId) -> Option<String> {
    let a = id.clone();
    h.store.read(move |rx| rx.sync().cursor(&a)).await.unwrap()
}

/// External changes a second mail client could make, touching distinct
/// messages (inbox mail archived, flags, an expunge, deliveries).
fn external_changes(server: &MockMailServer, tag: &str) {
    let inbox = server.role_key(MailboxRole::Inbox).unwrap();
    let all = server.all_messages();
    let in_inbox: Vec<String> = all
        .iter()
        .filter(|m| m.mailbox_keys.contains(&inbox))
        .map(|m| m.key.clone())
        .collect();
    let others: Vec<String> = all
        .iter()
        .filter(|m| !m.mailbox_keys.contains(&inbox))
        .map(|m| m.key.clone())
        .collect();
    server.set_flags_externally(&others[0..3], &[Flag::Flagged], &[]);
    server.set_flags_externally(&others[3..6], &[Flag::Seen], &[]);
    server.set_flags_externally(&in_inbox[0..2], &[], &[Flag::Seen]);
    server
        .mutate_externally(&ProviderMutation::Archive {
            keys: in_inbox[2..4].to_vec(),
        })
        .unwrap();
    server.expunge(&others[6..7]);
    for i in 0..3 {
        server
            .deliver_text(
                &addr("colleague@example.org"),
                &format!("Update {tag} {i}"),
                "Body text.",
            )
            .unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_and_incremental_sync_labels() {
    let h = Harness::new().await;
    h.start().await;
    let mut events = h.engine.subscribe();
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let acct = h.account(&id).await;
    assert!(acct.sync.coverage.complete);
    assert!(acct.sync.last_success_at.is_some());
    assert!(acct.sync.last_attempt_at.is_some());
    assert_eq!(
        acct.sync.coverage.message_count,
        server.all_messages().len() as u64
    );
    assert!(acct.sync.progress.is_none());
    assert!(acct.sync.error_category.is_none());
    // No new-mail notification for the initial sync.
    assert!(
        !drain(&mut events)
            .iter()
            .any(|e| matches!(e, ServerEvent::NewMail { .. }))
    );
    external_changes(&server, "a");
    h.synced(&id, &server).await;
    wait_event(&mut events, |e| matches!(e, ServerEvent::NewMail { .. })).await;
    // Native threads: every message of a provider thread shares one conversation.
    let msgs = server.all_messages();
    let mut by_thread = std::collections::HashMap::new();
    for m in &msgs {
        let mid = h.message_by_key(&id, &m.key).await.unwrap();
        let conv = h.state(&mid).await.unwrap().conversation_id;
        let prev = by_thread.insert(m.thread_key.clone().unwrap(), conv.clone());
        if let Some(p) = prev {
            assert_eq!(p, conv);
        }
    }
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_and_incremental_sync_folders() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    external_changes(&server, "b");
    h.synced(&id, &server).await;
    // Header threading put the demo threads together: fewer conversations
    // than messages, and never across accounts.
    let convs = h.conversations(ViewId::All, Some(&id)).await;
    assert!(convs.len() < server.all_messages().len());
    h.engine.stop().await;
}

/// Stops the engine after every committed batch and restarts it on the
/// same store: nothing is skipped or applied twice.
async fn resumable(model: MailboxModel) {
    let mut h = Harness::with_options(|o| o.sync_batch_size = 10).await;
    h.start().await;
    let (dataset, name) = match model {
        MailboxModel::Labels => (DatasetSpec::Demo(Persona::Personal), "labels"),
        MailboxModel::Folders => (DatasetSpec::Demo(Persona::Work), "folders"),
    };
    let server = h.factory.server(name, dataset, model);
    // One sync call per run, then failures.
    let mut rule = server.failures().inject(
        FailureRule::new(Operation::Sync, ErrorCategory::Transient)
            .after_calls(1)
            .always(),
    );
    let id = h.add_server(server.clone()).await;
    let mut cursors = Vec::new();
    let mut rounds = 0;
    let mut base = 0;
    loop {
        // One successful call (committed) and one refused call per run.
        eventually("one batch committed", || async {
            server.failures().calls(Operation::Sync) >= base + 2
                && h.phase(&id).await == SyncPhase::Backoff
        })
        .await;
        base = server.failures().calls(Operation::Sync);
        let c = cursor(&h, &id).await;
        assert!(c.is_some());
        assert!(!cursors.contains(&c), "a batch was applied twice");
        cursors.push(c);
        let state = h.account(&id).await.sync;
        rounds += 1;
        assert!(rounds < 40);
        h.restart().await;
        server.failures().remove(rule);
        let a = id.clone();
        let reconciling = h
            .store
            .read(move |rx| rx.sync().reconcile_state(&a))
            .await
            .unwrap()
            .reconciling;
        if !reconciling {
            assert!(state.coverage.complete);
            break;
        }
        rule = server.failures().inject(
            FailureRule::new(Operation::Sync, ErrorCategory::Transient)
                .after_calls(1)
                .always(),
        );
        h.start().await;
    }
    assert!(rounds >= 5, "only {rounds} batches");
    h.start().await;
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumable_after_every_batch_labels() {
    resumable(MailboxModel::Labels).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumable_after_every_batch_folders() {
    resumable(MailboxModel::Folders).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn failure_inside_a_batch_commit_rolls_back_data_and_cursor() {
    let h = Harness::new().await;
    h.start().await;
    h.factory.poison.store(true, Ordering::SeqCst);
    let (id, server) = h.labels().await;
    eventually("backoff after the failed commit", || async {
        h.phase(&id).await == SyncPhase::Backoff
    })
    .await;
    let acct = h.account(&id).await;
    assert_eq!(acct.sync.coverage.message_count, 0, "batch data leaked");
    assert!(
        cursor(&h, &id).await.is_none(),
        "cursor committed without its batch"
    );
    assert_eq!(acct.sync.error_category, Some(ErrorCategory::Transient));
    assert!(acct.sync.next_retry_at.is_some());
    h.factory.poison.store(false, Ordering::SeqCst);
    h.advance(Duration::from_secs(10), Duration::from_secs(1))
        .await;
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mail_delivered_during_initial_sync_is_not_lost() {
    let h = Harness::with_options(|o| o.sync_batch_size = 10).await;
    h.start().await;
    let mut events = h.engine.subscribe();
    let server = h.factory.server(
        "labels",
        DatasetSpec::Demo(Persona::Personal),
        MailboxModel::Labels,
    );
    server.failures().inject(
        FailureRule::new(Operation::Sync, ErrorCategory::Transient)
            .after_calls(2)
            .always(),
    );
    let id = h.add_server(server.clone()).await;
    eventually("initial sync interrupted", || async {
        h.phase(&id).await == SyncPhase::Backoff
    })
    .await;
    let keys: Vec<String> = (0..3)
        .map(|i| {
            server
                .deliver_text(
                    &addr("early@example.org"),
                    &format!("During initial {i}"),
                    "x",
                )
                .unwrap()
        })
        .collect();
    server.failures().clear();
    h.advance(Duration::from_secs(10), Duration::from_secs(1))
        .await;
    h.synced(&id, &server).await;
    for k in &keys {
        assert!(h.message_by_key(&id, k).await.is_some());
    }
    assert!(
        !drain(&mut events)
            .iter()
            .any(|e| matches!(e, ServerEvent::NewMail { .. })),
        "new_mail during the initial sync"
    );
    h.engine.stop().await;
}

async fn chaos(model: MailboxModel) {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = match model {
        MailboxModel::Labels => h.labels().await,
        MailboxModel::Folders => h.folders().await,
    };
    h.synced(&id, &server).await;
    server.set_chaos(Chaos {
        duplicate: true,
        reorder: true,
    });
    if model == MailboxModel::Labels {
        let label = server.create_mailbox("Chaos", None).unwrap();
        h.synced(&id, &server).await;
        let keys: Vec<String> = server
            .all_messages()
            .iter()
            .take(8)
            .map(|m| m.key.clone())
            .collect();
        server
            .mutate_externally(&ProviderMutation::AddMailbox {
                keys,
                mailbox_key: label,
            })
            .unwrap();
    }
    external_changes(&server, "c");
    h.synced(&id, &server).await;
    external_changes(&server, "d");
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicated_and_reordered_delivery_labels() {
    chaos(MailboxModel::Labels).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn duplicated_and_reordered_delivery_folders() {
    chaos(MailboxModel::Folders).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_cursor_reconciles_and_keeps_app_local_data() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let convs = h.conversations(ViewId::Inbox, Some(&id)).await;
    let multi: Vec<_> = convs.iter().filter(|c| c.message_count >= 2).collect();
    let pinned = multi[0].id.clone();
    let snoozed = convs.iter().find(|c| c.id != pinned).unwrap().id.clone();
    let drafted = convs
        .iter()
        .find(|c| c.id != pinned && c.id != snoozed)
        .unwrap()
        .id
        .clone();
    let pending = convs
        .iter()
        .find(|c| c.id != pinned && c.id != snoozed && c.id != drafted && c.unread_count > 0)
        .unwrap()
        .id
        .clone();
    h.action(ActionType::Pin, std::slice::from_ref(&pinned))
        .await;
    let mut snooze = request(ActionType::Snooze, std::slice::from_ref(&snoozed));
    snooze.snooze_until = Some(T0.checked_add(Duration::from_hours(48)).unwrap());
    h.engine.perform_action(snooze).await.unwrap();
    let mut prio = request(ActionType::SetPriority, std::slice::from_ref(&drafted));
    prio.priority = Some(offtray_contracts::domain::Priority::High);
    h.engine.perform_action(prio).await.unwrap();
    let source = h.states(&drafted).await[0].id.clone();
    let draft = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::Reply,
            in_reply_to_message_id: Some(source),
            content: None,
        })
        .await
        .unwrap();
    // A mutation that stays pending (the provider keeps failing it).
    server
        .failures()
        .inject(FailureRule::new(Operation::Mutate, ErrorCategory::Transient).always());
    h.action(ActionType::MarkRead, std::slice::from_ref(&pending))
        .await;
    eventually("mutation attempted", || async {
        server.failures().calls(Operation::Mutate) >= 1
    })
    .await;
    // Changes the engine does not see incrementally: mail vanishes, then the
    // cursor expires.
    let pinned_states = h.states(&pinned).await;
    let gone_in_pinned = pinned_states[0].provider_key.clone();
    let lonely = h
        .conversations(ViewId::All, Some(&id))
        .await
        .into_iter()
        .find(|c| c.message_count == 1 && ![&pinned, &snoozed, &drafted, &pending].contains(&&c.id))
        .unwrap();
    let lonely_key = h.states(&lonely.id).await[0].provider_key.clone();
    h.engine
        .update_account(
            &id,
            offtray_contracts::api::UpdateAccountRequest {
                paused: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    eventually("paused", || async {
        h.phase(&id).await == SyncPhase::Paused
    })
    .await;
    server.expunge(&[gone_in_pinned.clone(), lonely_key.clone()]);
    server.expire_cursors();
    h.engine
        .update_account(
            &id,
            offtray_contracts::api::UpdateAccountRequest {
                paused: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    eventually("reconciled", || async {
        h.message_by_key(&id, &lonely_key).await.is_none() && h.phase(&id).await == SyncPhase::Idle
    })
    .await;
    assert!(h.message_by_key(&id, &gone_in_pinned).await.is_none());
    // App-local data survived.
    assert!(h.conversation(&pinned).await.unwrap().pinned);
    assert_eq!(
        h.conversation(&drafted).await.unwrap().priority,
        offtray_contracts::domain::Priority::High
    );
    assert!(
        h.conversation(&snoozed)
            .await
            .unwrap()
            .snoozed_until
            .is_some()
    );
    let d = draft.id.clone();
    assert!(
        h.store
            .read(move |rx| rx.drafts().get(&d, None))
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(h.pending_mutations(&id).await, 1);
    // The pending mark-read is still shown (stale-state protection), the
    // rest equals the provider.
    let pending_states = h.states(&pending).await;
    assert!(pending_states.iter().all(|s| !s.unread));
    server.failures().clear();
    h.advance(Duration::from_mins(10), Duration::from_secs(30))
        .await;
    h.mutations_settled(&id).await;
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mailbox_reset_rename_and_delete() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let inbox_key = server.role_key(MailboxRole::Inbox).unwrap();
    let pinned = h.conversations(ViewId::Inbox, Some(&id)).await[0]
        .id
        .clone();
    h.action(ActionType::Pin, std::slice::from_ref(&pinned))
        .await;
    server.reset_mailbox(&inbox_key).unwrap();
    h.synced(&id, &server).await;
    // Re-keyed copies rejoined their conversation; the pin survived.
    let c = h.conversation(&pinned).await.unwrap();
    assert!(c.pinned);
    assert!(c.message_count >= 1);
    // Create, rename, delete a folder.
    let key = server.create_mailbox("Projects", None).unwrap();
    eventually("mailbox announced", || async {
        let (a, k) = (id.clone(), key.clone());
        h.store
            .read(move |rx| rx.mailboxes().id_by_key(&a, &k))
            .await
            .unwrap()
            .is_some()
    })
    .await;
    let mb = h.mailbox_id(&id, &key).await;
    server.rename_mailbox(&key, "Clients").unwrap();
    eventually("renamed", || async {
        let m = mb.clone();
        h.store
            .read(move |rx| rx.mailboxes().get(&m, None))
            .await
            .unwrap()
            .is_some_and(|m| m.name == "Clients")
    })
    .await;
    server.delete_mailbox(&key).unwrap();
    eventually("deleted", || async {
        let m = mb.clone();
        h.store
            .read(move |rx| rx.mailboxes().get(&m, None))
            .await
            .unwrap()
            .is_none()
    })
    .await;
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_revoked_isolates_the_account() {
    let h = Harness::new().await;
    h.start().await;
    let (a, sa) = h.labels().await;
    let (b, sb) = h.folders().await;
    h.synced(&a, &sa).await;
    h.synced(&b, &sb).await;
    sa.revoke_credentials();
    sa.deliver_text(&addr("x@example.org"), "Wake", "x")
        .unwrap();
    eventually("auth required", || async {
        h.phase(&a).await == SyncPhase::AuthRequired
    })
    .await;
    let state = h.account(&a).await.sync;
    assert_eq!(state.error_category, Some(ErrorCategory::Auth));
    assert!(state.error_message.is_some());
    // The other account keeps syncing.
    sb.deliver_text(&addr("y@example.org"), "Still here", "y")
        .unwrap();
    h.synced(&b, &sb).await;
    // No retries while parked.
    let calls = Harness::calls(&sa);
    h.advance(Duration::from_hours(6), Duration::from_mins(5))
        .await;
    assert_eq!(Harness::calls(&sa), calls);
    sa.restore_credentials();
    h.engine.request_sync(&a).await.unwrap();
    h.synced(&a, &sa).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rate_limit_honours_retry_after() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    server.failures().inject(
        FailureRule::new(Operation::Sync, ErrorCategory::RateLimited)
            .retry_after(Duration::from_secs(120)),
    );
    let before = server.failures().calls(Operation::Sync);
    server
        .deliver_text(&addr("x@example.org"), "Limited", "x")
        .unwrap();
    eventually("backoff", || async {
        h.phase(&id).await == SyncPhase::Backoff
    })
    .await;
    let state = h.account(&id).await.sync;
    let retry = state.next_retry_at.unwrap();
    assert!(retry.duration_since(T0).unwrap() >= Duration::from_secs(120));
    assert_eq!(state.error_category, Some(ErrorCategory::RateLimited));
    let failed_calls = server.failures().calls(Operation::Sync);
    assert_eq!(failed_calls, before + 1);
    h.advance(Duration::from_secs(100), Duration::from_secs(10))
        .await;
    assert_eq!(
        server.failures().calls(Operation::Sync),
        failed_calls,
        "retried too early"
    );
    h.advance(Duration::from_secs(40), Duration::from_secs(10))
        .await;
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn idle_is_idle_and_persistent_failure_is_no_hot_loop() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    h.bodies_prefetched(&id).await;
    eventually("sync worker parked", || async {
        server.failures().calls(Operation::WaitForChanges) > 0
    })
    .await;
    // Idle: a week of virtual time, no adapter call and no timer.
    let calls = Harness::calls(&server);
    let wakeups = h.clock.wakeups();
    let armed = h.clock.pending_timers();
    h.advance(Duration::from_hours(7 * 24), Duration::from_mins(10))
        .await;
    assert_eq!(Harness::calls(&server), calls, "adapter called while idle");
    assert_eq!(h.clock.wakeups(), wakeups, "timer fired while idle");
    assert_eq!(armed, 0, "timers armed while idle");
    // Persistent failure: bounded retries per hour.
    server
        .failures()
        .inject(FailureRule::new(Operation::Sync, ErrorCategory::Transient).always());
    let start = server.failures().calls(Operation::Sync);
    let w0 = h.clock.wakeups();
    let end = h.clock.now().checked_add(Duration::from_hours(24)).unwrap();
    server
        .deliver_text(&addr("x@example.org"), "Fail", "x")
        .unwrap();
    // A fixed-rate clock can outrun the real store on a busy runner. Wait
    // for each failure to commit and arm its retry before advancing time.
    let attempts = loop {
        eventually("sync retry armed at the reported deadline", || async {
            let retry = h.account(&id).await.sync.next_retry_at;
            retry.is_some_and(|at| at > h.clock.now() && h.clock.next_deadline() == Some(at))
        })
        .await;
        let attempts = server.failures().calls(Operation::Sync) - start;
        assert!(
            attempts <= 12 + 24 * 4 + 2,
            "hot loop: {attempts} attempts in a day"
        );
        let retry = h.clock.next_deadline().unwrap();
        if retry > end {
            h.clock.set(end);
            break attempts;
        }
        assert_eq!(h.clock.set(retry), 1, "expected one retry timer");
    };
    let fired = h.clock.wakeups() - w0;
    assert!(attempts >= 12, "gave up too early: {attempts}");
    assert!(
        fired <= attempts + 2,
        "{fired} wakeups for {attempts} attempts"
    );
    assert_eq!(h.phase(&id).await, SyncPhase::Error);
    server.failures().clear();
    h.engine.request_sync(&id).await.unwrap();
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn initial_window_then_backfill_records_coverage_honestly() {
    // Window without backfill: only recent mail, coverage incomplete.
    let h = Harness::with_options(|o| {
        o.initial_sync_window = Some(Duration::from_hours(24 * 14));
        o.backfill_history = false;
    })
    .await;
    h.start().await;
    let (id, server) = h.labels().await;
    let since = T0.checked_sub(Duration::from_hours(24 * 14)).unwrap();
    let recent = server
        .all_messages()
        .iter()
        .filter(|m| m.received_at >= since)
        .count() as u64;
    let total = server.all_messages().len() as u64;
    assert!(recent < total, "the demo pack should reach further back");
    eventually("window synced", || async {
        let s = h.account(&id).await.sync;
        s.phase == SyncPhase::Idle && s.coverage.message_count == recent
    })
    .await;
    let s = h.account(&id).await.sync;
    assert!(!s.coverage.complete);
    assert!(s.coverage.oldest_synced_at.unwrap() >= since);
    h.engine.stop().await;

    // With backfill the rest follows and coverage becomes complete.
    let h = Harness::with_options(|o| {
        o.initial_sync_window = Some(Duration::from_hours(24 * 14));
        o.backfill_history = true;
    })
    .await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    eventually("complete", || async {
        h.account(&id).await.sync.coverage.complete
    })
    .await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deliveries_into_other_mailboxes_and_flags_sync() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let archive = server.role_key(MailboxRole::Archive).unwrap();
    let raw = offtray_testkit::mail::compose(&offtray_testkit::mail::Compose {
        message_id: "<archived-1@example.org>",
        date_ms: T0.as_millis(),
        from: &addr("a@example.org"),
        to: &[addr("nora@quillmere.example")],
        subject: "Filed directly",
        text: "x",
        in_reply_to: None,
        references: &[],
    });
    server
        .deliver(
            raw.into(),
            &DeliverOptions {
                mailbox_key: Some(archive),
                flags: ProviderMessageFlags {
                    seen: true,
                    ..ProviderMessageFlags::default()
                },
                ..DeliverOptions::default()
            },
        )
        .unwrap();
    h.synced(&id, &server).await;
    h.engine.stop().await;
}
