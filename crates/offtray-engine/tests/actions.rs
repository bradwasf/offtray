//! Triage through the mutation outbox, asserting provider-side state on the
//! mock server: every action, capabilities, idempotency, undo (incl. cancel
//! while queued), stale-state protection, partial failure, re-keying,
//! conflicting clients, snooze, Done with a later reply.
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

use std::collections::BTreeSet;
use std::time::Duration;

use common::*;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::api::{
    ActionStatus, ActionType, CreateDraftRequest, UpdateAccountRequest, ViewId,
};
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{DraftKind, MailboxRole, Priority, SyncPhase};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::ids::{AccountId, ConversationId, Instant};
use offtray_provider_mock::{
    DatasetSpec, DeliverOptions, FailureRule, Flag, MockMailServer, Operation, PartialFailure,
    Persona, SystemFolder,
};

type Snap = BTreeSet<(String, bool, bool, Vec<String>)>;

/// Provider truth for a set of messages, by Message-ID (keys change on
/// folder moves): (message id, seen, flagged, mailboxes).
fn snapshot(server: &MockMailServer, rfc: &BTreeSet<String>) -> Snap {
    server
        .all_messages()
        .into_iter()
        .filter_map(|m| {
            let id = m.headers.message_id.clone()?;
            rfc.contains(&id).then(|| {
                let mut k = m.mailbox_keys.clone();
                k.sort();
                (id, m.flags.seen, m.flags.flagged, k)
            })
        })
        .collect()
}

async fn rfc_ids(h: &Harness, server: &MockMailServer, conv: &ConversationId) -> BTreeSet<String> {
    let keys: BTreeSet<String> = h
        .states(conv)
        .await
        .into_iter()
        .map(|s| s.provider_key)
        .collect();
    server
        .all_messages()
        .into_iter()
        .filter(|m| keys.contains(&m.key))
        .filter_map(|m| m.headers.message_id)
        .collect()
}

async fn settled(h: &Harness, id: &AccountId, server: &MockMailServer) {
    h.mutations_settled(id).await;
    h.synced(id, server).await;
}

fn in_role(server: &MockMailServer, role: MailboxRole, snap: &Snap) -> usize {
    let key = server.role_key(role).unwrap();
    snap.iter().filter(|(_, _, _, k)| k.contains(&key)).count()
}

async fn inbox_conv(h: &Harness, id: &AccountId, min_messages: u64) -> ConversationId {
    h.conversations(ViewId::Inbox, Some(id))
        .await
        .into_iter()
        .find(|c| c.message_count >= min_messages && !c.pending)
        .unwrap()
        .id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_action_reaches_the_provider_labels() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 2).await;
    let rfc = rfc_ids(&h, &server, &conv).await;
    let inbox = server.role_key(MailboxRole::Inbox).unwrap();

    // Done: inbox-placed messages lose INBOX; nothing is deleted.
    let before = snapshot(&server, &rfc);
    let r = h
        .action(ActionType::Done, std::slice::from_ref(&conv))
        .await;
    assert_eq!(r.status, ActionStatus::Queued);
    assert!(r.undoable);
    // Optimistic: already out of the inbox view locally.
    assert!(
        !h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv)
    );
    settled(&h, &id, &server).await;
    let after = snapshot(&server, &rfc);
    assert_eq!(after.len(), before.len());
    assert_eq!(in_role(&server, MailboxRole::Inbox, &after), 0);
    assert!(
        h.conversations(ViewId::Done, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv)
    );

    // Restore.
    h.action(ActionType::Restore, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert!(in_role(&server, MailboxRole::Inbox, &snapshot(&server, &rfc)) > 0);

    // Read state and stars.
    h.action(ActionType::MarkRead, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert!(snapshot(&server, &rfc).iter().all(|(_, seen, _, _)| *seen));
    h.action(ActionType::MarkUnread, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert_eq!(
        snapshot(&server, &rfc)
            .iter()
            .filter(|(_, seen, _, _)| !seen)
            .count(),
        1
    );
    h.action(ActionType::Unstar, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    h.action(ActionType::Star, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert_eq!(
        snapshot(&server, &rfc)
            .iter()
            .filter(|(_, _, f, _)| *f)
            .count(),
        1
    );
    h.action(ActionType::Unstar, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert!(snapshot(&server, &rfc).iter().all(|(_, _, f, _)| !f));

    // Labels.
    let label = server.create_mailbox("Receipts", None).unwrap();
    eventually("label synced", || async {
        let (a, k) = (id.clone(), label.clone());
        h.store
            .read(move |rx| rx.mailboxes().id_by_key(&a, &k))
            .await
            .unwrap()
            .is_some()
    })
    .await;
    let label_id = h.mailbox_id(&id, &label).await;
    let mut add = request(ActionType::AddLabel, std::slice::from_ref(&conv));
    add.mailbox_id = Some(label_id.clone());
    h.engine.perform_action(add).await.unwrap();
    settled(&h, &id, &server).await;
    assert!(
        snapshot(&server, &rfc)
            .iter()
            .all(|(_, _, _, k)| k.contains(&label))
    );
    let mut remove = request(ActionType::RemoveLabel, std::slice::from_ref(&conv));
    remove.mailbox_id = Some(label_id.clone());
    h.engine.perform_action(remove).await.unwrap();
    settled(&h, &id, &server).await;
    assert!(
        snapshot(&server, &rfc)
            .iter()
            .all(|(_, _, _, k)| !k.contains(&label))
    );

    // Move to a label: labelled, out of the inbox.
    let mut mv = request(ActionType::Move, std::slice::from_ref(&conv));
    mv.mailbox_id = Some(label_id);
    h.engine.perform_action(mv).await.unwrap();
    settled(&h, &id, &server).await;
    let s = snapshot(&server, &rfc);
    assert!(s.iter().any(|(_, _, _, k)| k.contains(&label)));
    assert_eq!(in_role(&server, MailboxRole::Inbox, &s), 0);

    // Spam and back.
    h.action(ActionType::Spam, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert!(in_role(&server, MailboxRole::Junk, &snapshot(&server, &rfc)) > 0);
    h.action(ActionType::NotSpam, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    let s = snapshot(&server, &rfc);
    assert_eq!(in_role(&server, MailboxRole::Junk, &s), 0);
    assert!(s.iter().any(|(_, _, _, k)| k.contains(&inbox)));

    // Trash: in trash, nothing deleted.
    h.action(ActionType::Trash, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    let s = snapshot(&server, &rfc);
    assert_eq!(s.len(), rfc.len());
    assert_eq!(in_role(&server, MailboxRole::Trash, &s), s.len());

    // App-only actions never reach the provider.
    let mutates = server.failures().calls(Operation::Mutate);
    let other = inbox_conv(&h, &id, 1).await;
    for t in [ActionType::Pin, ActionType::Unpin] {
        let r = h.action(t, std::slice::from_ref(&other)).await;
        assert_eq!(r.status, ActionStatus::Applied);
    }
    let mut p = request(ActionType::SetPriority, std::slice::from_ref(&other));
    p.priority = Some(Priority::High);
    h.engine.perform_action(p).await.unwrap();
    assert_eq!(
        h.conversation(&other).await.unwrap().priority,
        Priority::High
    );
    let mut sn = request(ActionType::Snooze, std::slice::from_ref(&other));
    sn.snooze_until = Some(T0.checked_add(Duration::from_hours(3)).unwrap());
    h.engine.perform_action(sn).await.unwrap();
    assert!(
        h.conversation(&other)
            .await
            .unwrap()
            .snoozed_until
            .is_some()
    );
    h.action(ActionType::Unsnooze, std::slice::from_ref(&other))
        .await;
    assert!(
        h.conversation(&other)
            .await
            .unwrap()
            .snoozed_until
            .is_none()
    );
    settle().await;
    assert_eq!(server.failures().calls(Operation::Mutate), mutates);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_action_reaches_the_provider_folders() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 1).await;
    let rfc = rfc_ids(&h, &server, &conv).await;
    let archive = server.role_key(MailboxRole::Archive).unwrap();
    h.action(ActionType::Done, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    let s = snapshot(&server, &rfc);
    assert!(s.iter().any(|(_, _, _, k)| k == &vec![archive.clone()]));
    assert_eq!(in_role(&server, MailboxRole::Inbox, &s), 0);
    h.action(ActionType::Restore, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert!(in_role(&server, MailboxRole::Inbox, &snapshot(&server, &rfc)) > 0);
    h.action(ActionType::Spam, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert!(in_role(&server, MailboxRole::Junk, &snapshot(&server, &rfc)) > 0);
    h.action(ActionType::NotSpam, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    let folder = server.create_mailbox("Clients", None).unwrap();
    eventually("folder synced", || async {
        let (a, k) = (id.clone(), folder.clone());
        h.store
            .read(move |rx| rx.mailboxes().id_by_key(&a, &k))
            .await
            .unwrap()
            .is_some()
    })
    .await;
    let mut mv = request(ActionType::Move, std::slice::from_ref(&conv));
    mv.mailbox_id = Some(h.mailbox_id(&id, &folder).await);
    h.engine.perform_action(mv).await.unwrap();
    settled(&h, &id, &server).await;
    assert!(
        snapshot(&server, &rfc)
            .iter()
            .any(|(_, _, _, k)| k == &vec![folder.clone()])
    );
    h.action(ActionType::MarkRead, std::slice::from_ref(&conv))
        .await;
    h.action(ActionType::Star, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    let s = snapshot(&server, &rfc);
    assert!(s.iter().all(|(_, seen, _, _)| *seen));
    assert!(s.iter().any(|(_, _, f, _)| *f));
    h.action(ActionType::Trash, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    let s = snapshot(&server, &rfc);
    assert_eq!(in_role(&server, MailboxRole::Trash, &s), s.len());
    // Labels do not exist on a folders account.
    let mut add = request(ActionType::AddLabel, std::slice::from_ref(&conv));
    add.mailbox_id = Some(h.mailbox_id(&id, &folder).await);
    let e = h.engine.perform_action(add).await.unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Unsupported);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_capability_is_refused_without_a_substitute() {
    let h = Harness::new().await;
    h.start().await;
    let server = h.factory.server_with(
        "bare",
        DatasetSpec::Demo(Persona::Work),
        MailboxModel::Folders,
        &[SystemFolder::Archive, SystemFolder::Junk],
    );
    let id = h.add_server(server.clone()).await;
    h.synced(&id, &server).await;
    let caps = h.account(&id).await.capabilities;
    assert!(!caps.archive && !caps.spam);
    let conv = inbox_conv(&h, &id, 1).await;
    let before = snapshot(&server, &rfc_ids(&h, &server, &conv).await);
    for t in [ActionType::Done, ActionType::Spam] {
        let req = request(t, std::slice::from_ref(&conv));
        let op = req.operation_id.clone();
        let e = h.engine.perform_action(req.clone()).await.unwrap_err();
        assert_eq!(e.code, ApiErrorCode::Unsupported);
        // Nothing was recorded: the same id is still free.
        assert!(h.engine.undo_action(&op).await.is_err());
    }
    settle().await;
    assert_eq!(server.failures().calls(Operation::Mutate), 0);
    assert_eq!(
        snapshot(&server, &rfc_ids(&h, &server, &conv).await),
        before
    );
    assert!(
        h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv)
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replaying_an_operation_returns_the_stored_result() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 1).await;
    let req = request(ActionType::Done, std::slice::from_ref(&conv));
    let first = h.engine.perform_action(req.clone()).await.unwrap();
    settled(&h, &id, &server).await;
    let mutates = server.failures().calls(Operation::Mutate);
    let again = h.engine.perform_action(req.clone()).await.unwrap();
    assert_eq!(again.operation_id, first.operation_id);
    assert_eq!(
        again.affected_conversation_ids,
        first.affected_conversation_ids
    );
    // The stored result was brought up to date by the worker.
    assert_eq!(again.status, ActionStatus::Applied);
    settle().await;
    assert_eq!(server.failures().calls(Operation::Mutate), mutates);
    assert_eq!(h.pending_mutations(&id).await, 0);
    // The same id for another request is a conflict.
    let mut other = req.clone();
    other.action = ActionType::Trash;
    let e = h.engine.perform_action(other).await.unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict);
    h.engine.stop().await;
}

/// Performs `action`, waits, undoes it, waits: provider and local state are
/// back to what they were.
async fn round_trip(
    h: &Harness,
    id: &AccountId,
    server: &MockMailServer,
    action: ActionType,
    conv: &ConversationId,
    mailbox: Option<offtray_contracts::ids::MailboxId>,
) {
    let rfc = rfc_ids(h, server, conv).await;
    let before = snapshot(server, &rfc);
    let summary = h.conversation(conv).await.unwrap();
    let mut req = request(action, std::slice::from_ref(conv));
    req.mailbox_id = mailbox;
    req.snooze_until = Some(T0.checked_add(Duration::from_hours(30)).unwrap());
    req.priority = Some(Priority::Low);
    let r = h.engine.perform_action(req).await.unwrap();
    assert!(r.undoable, "{action:?} changed nothing");
    settled(h, id, server).await;
    let undone = h.engine.undo_action(&r.operation_id).await.unwrap();
    assert!(!undone.undoable);
    // An undo is idempotent too.
    let again = h.engine.undo_action(&r.operation_id).await.unwrap();
    assert_eq!(again.operation_id, undone.operation_id);
    settled(h, id, server).await;
    assert_eq!(
        snapshot(server, &rfc),
        before,
        "{action:?} not undone at the provider"
    );
    let now = h.conversation(conv).await.unwrap();
    assert_eq!(now.pinned, summary.pinned, "{action:?}");
    assert_eq!(now.priority, summary.priority, "{action:?}");
    assert_eq!(now.snoozed_until, summary.snoozed_until, "{action:?}");
    assert_eq!(now.unread_count, summary.unread_count, "{action:?}");
    assert_eq!(now.starred, summary.starred, "{action:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_restores_every_undoable_action_labels() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let label = server.create_mailbox("Undo", None).unwrap();
    eventually("label synced", || async {
        let (a, k) = (id.clone(), label.clone());
        h.store
            .read(move |rx| rx.mailboxes().id_by_key(&a, &k))
            .await
            .unwrap()
            .is_some()
    })
    .await;
    let label_id = h.mailbox_id(&id, &label).await;
    let unread = h
        .conversations(ViewId::Inbox, Some(&id))
        .await
        .into_iter()
        .find(|c| c.unread_count > 0)
        .unwrap()
        .id;
    let conv = inbox_conv(&h, &id, 1).await;
    for (action, target, mailbox) in [
        (ActionType::Done, &conv, None),
        (ActionType::MarkRead, &unread, None),
        (ActionType::Star, &conv, None),
        (ActionType::Pin, &conv, None),
        (ActionType::Trash, &conv, None),
        (ActionType::Spam, &conv, None),
        (ActionType::Move, &conv, Some(label_id.clone())),
        (ActionType::AddLabel, &conv, Some(label_id.clone())),
        (ActionType::Snooze, &conv, None),
        (ActionType::SetPriority, &conv, None),
    ] {
        round_trip(&h, &id, &server, action, target, mailbox).await;
    }
    // Inverses of the inverse actions, from a state where they apply.
    let r = h
        .action(ActionType::MarkRead, std::slice::from_ref(&unread))
        .await;
    let _ = r;
    settled(&h, &id, &server).await;
    round_trip(&h, &id, &server, ActionType::MarkUnread, &unread, None).await;
    h.action(ActionType::Star, std::slice::from_ref(&conv))
        .await;
    h.action(ActionType::Pin, std::slice::from_ref(&conv)).await;
    let mut add = request(ActionType::AddLabel, std::slice::from_ref(&conv));
    add.mailbox_id = Some(label_id.clone());
    h.engine.perform_action(add).await.unwrap();
    let mut sn = request(ActionType::Snooze, std::slice::from_ref(&conv));
    sn.snooze_until = Some(T0.checked_add(Duration::from_hours(50)).unwrap());
    h.engine.perform_action(sn).await.unwrap();
    settled(&h, &id, &server).await;
    round_trip(&h, &id, &server, ActionType::Unstar, &conv, None).await;
    round_trip(&h, &id, &server, ActionType::Unpin, &conv, None).await;
    round_trip(
        &h,
        &id,
        &server,
        ActionType::RemoveLabel,
        &conv,
        Some(label_id),
    )
    .await;
    round_trip(&h, &id, &server, ActionType::Unsnooze, &conv, None).await;
    h.action(ActionType::Done, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    round_trip(&h, &id, &server, ActionType::Restore, &conv, None).await;
    h.action(ActionType::Spam, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    round_trip(&h, &id, &server, ActionType::NotSpam, &conv, None).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_restores_folder_moves() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 1).await;
    for action in [ActionType::Done, ActionType::Trash, ActionType::Spam] {
        round_trip(&h, &id, &server, action, &conv, None).await;
    }
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_while_queued_cancels_without_a_round_trip() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 1).await;
    let rfc = rfc_ids(&h, &server, &conv).await;
    let before = snapshot(&server, &rfc);
    h.engine
        .update_account(
            &id,
            UpdateAccountRequest {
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
    let r = h
        .action(ActionType::Done, std::slice::from_ref(&conv))
        .await;
    assert_eq!(h.pending_mutations(&id).await, 1);
    let undone = h.engine.undo_action(&r.operation_id).await.unwrap();
    assert_eq!(undone.status, ActionStatus::Applied);
    assert_eq!(h.pending_mutations(&id).await, 0);
    assert!(
        h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv)
    );
    h.engine
        .update_account(
            &id,
            UpdateAccountRequest {
                paused: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    h.synced(&id, &server).await;
    assert_eq!(server.failures().calls(Operation::Mutate), 0);
    assert_eq!(snapshot(&server, &rfc), before);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_sync_data_does_not_undo_a_pending_mutation_and_later_changes_win() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let conv = h
        .conversations(ViewId::Inbox, Some(&id))
        .await
        .into_iter()
        .find(|c| c.unread_count > 0 && !c.starred)
        .unwrap()
        .id;
    let target = h
        .states(&conv)
        .await
        .into_iter()
        .find(|s| s.unread)
        .unwrap();
    // The provider refuses the first attempt: the mutation waits in the queue.
    server.failures().inject(
        FailureRule::new(Operation::Mutate, ErrorCategory::Transient)
            .retry_after(Duration::from_secs(60)),
    );
    h.action(ActionType::MarkRead, std::slice::from_ref(&conv))
        .await;
    eventually("first attempt failed", || async {
        server.failures().calls(Operation::Mutate) == 1
    })
    .await;
    assert_eq!(h.pending_mutations(&id).await, 1);
    // Another client stars it: sync reports the old (unread) state plus the star.
    server.set_flags_externally(
        std::slice::from_ref(&target.provider_key),
        &[Flag::Flagged],
        &[],
    );
    eventually("star synced", || async {
        h.state(&target.id).await.unwrap().starred
    })
    .await;
    let s = h.state(&target.id).await.unwrap();
    assert!(!s.unread, "stale sync data undid the optimistic read state");
    // The retry applies it.
    h.advance(Duration::from_secs(90), Duration::from_secs(5))
        .await;
    h.mutations_settled(&id).await;
    h.synced(&id, &server).await;
    assert!(server.message(&target.provider_key).unwrap().flags.seen);
    // After confirmation a genuine later change by another client wins.
    server.set_flags_externally(
        std::slice::from_ref(&target.provider_key),
        &[],
        &[Flag::Seen],
    );
    eventually("unread again", || async {
        h.state(&target.id).await.unwrap().unread
    })
    .await;
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_failure_rolls_back_only_the_failed_items() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let unread: Vec<_> = h
        .conversations(ViewId::All, Some(&id))
        .await
        .into_iter()
        .filter(|c| c.unread_count > 0)
        .take(3)
        .collect();
    assert_eq!(unread.len(), 3);
    let mut targets = Vec::new();
    for c in &unread {
        targets.push(
            h.states(&c.id)
                .await
                .into_iter()
                .find(|s| s.unread)
                .unwrap(),
        );
    }
    server.failures().fail_mutation_items(PartialFailure {
        keys: vec![targets[1].provider_key.clone()],
        every: None,
        category: ErrorCategory::Permanent,
        times: 1,
    });
    let mut req = request(ActionType::MarkRead, &[]);
    req.message_ids = targets.iter().map(|t| t.id.clone()).collect();
    h.engine.perform_action(req.clone()).await.unwrap();
    h.mutations_settled(&id).await;
    let result = h.engine.perform_action(req).await.unwrap();
    assert_eq!(result.status, ActionStatus::PartiallyFailed);
    assert_eq!(result.failures.len(), 1);
    assert_eq!(result.failures[0].id, targets[1].conversation_id.as_str());
    assert_eq!(result.failures[0].category, ErrorCategory::Permanent);
    h.synced(&id, &server).await;
    assert!(server.message(&targets[0].provider_key).unwrap().flags.seen);
    assert!(!server.message(&targets[1].provider_key).unwrap().flags.seen);
    assert!(server.message(&targets[2].provider_key).unwrap().flags.seen);
    assert!(
        h.state(&targets[1].id).await.unwrap().unread,
        "not rolled back"
    );
    assert!(!h.state(&targets[0].id).await.unwrap().unread);
    let failed = h.conversation(&targets[1].conversation_id).await.unwrap();
    assert!(failed.failed);
    assert!(
        !h.conversation(&targets[0].conversation_id)
            .await
            .unwrap()
            .failed
    );
    assert_eq!(h.account(&id).await.sync.failed_mutations, 1);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn final_failure_rolls_back_and_marks_the_conversation() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 1).await;
    server.failures().inject(FailureRule::new(
        Operation::Mutate,
        ErrorCategory::Permanent,
    ));
    let r = h
        .action(ActionType::Done, std::slice::from_ref(&conv))
        .await;
    h.mutations_settled(&id).await;
    let c = h.conversation(&conv).await.unwrap();
    assert!(c.failed);
    assert!(
        h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|x| x.id == conv)
    );
    let mut replay = request(ActionType::Done, std::slice::from_ref(&conv));
    replay.operation_id = r.operation_id.clone();
    let stored = h.engine.perform_action(replay).await.unwrap();
    assert_eq!(stored.status, ActionStatus::Failed);
    assert!(!stored.failures[0].message.is_empty());
    h.synced(&id, &server).await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn folder_moves_rekey_and_keep_app_local_data() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.folders().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 1).await;
    let message = h
        .states(&conv)
        .await
        .into_iter()
        .find(|s| s.placement == offtray_storage::repos::Placement::Inbox)
        .unwrap();
    h.action(ActionType::Pin, std::slice::from_ref(&conv)).await;
    let draft = h
        .engine
        .create_draft(CreateDraftRequest {
            account_id: id.clone(),
            kind: DraftKind::Reply,
            in_reply_to_message_id: Some(message.id.clone()),
            content: None,
        })
        .await
        .unwrap();
    // The body is stored: it must survive the move too.
    let body = h.engine.message_body(&message.id, false).await.unwrap();
    assert!(body.text.is_some() || body.html.is_some());
    h.action(ActionType::Done, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    let moved = h
        .state(&message.id)
        .await
        .expect("same message id after the move");
    assert_ne!(moved.provider_key, message.provider_key);
    assert_eq!(
        moved.mailbox_keys,
        vec![server.role_key(MailboxRole::Archive).unwrap()]
    );
    assert!(h.conversation(&conv).await.unwrap().pinned);
    let d = draft.id.clone();
    let stored = h
        .store
        .read(move |rx| rx.drafts().get(&d, None))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.in_reply_to_message_id, Some(message.id.clone()));
    let m = message.id.clone();
    assert!(
        h.store
            .read(move |rx| rx.messages().body(&m, None))
            .await
            .unwrap()
            .is_some()
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn conflicting_actions_from_two_clients_converge() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 2).await;
    let rfc = rfc_ids(&h, &server, &conv).await;
    let (a, b) = tokio::join!(
        h.engine
            .perform_action(request(ActionType::Done, std::slice::from_ref(&conv))),
        h.engine
            .perform_action(request(ActionType::Trash, std::slice::from_ref(&conv))),
    );
    a.unwrap();
    b.unwrap();
    let (c, d) = tokio::join!(
        h.engine
            .perform_action(request(ActionType::MarkRead, std::slice::from_ref(&conv))),
        h.engine
            .perform_action(request(ActionType::Star, std::slice::from_ref(&conv))),
    );
    c.unwrap();
    d.unwrap();
    settled(&h, &id, &server).await;
    let s = snapshot(&server, &rfc);
    // Trash wins whichever order they were queued in (trash also leaves the inbox).
    assert_eq!(in_role(&server, MailboxRole::Trash, &s), s.len());
    assert_eq!(in_role(&server, MailboxRole::Inbox, &s), 0);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snooze_wakes_on_time_and_after_a_restart() {
    let mut h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let convs = h.conversations(ViewId::Inbox, Some(&id)).await;
    let (a, b) = (convs[0].id.clone(), convs[1].id.clone());
    for (c, hours) in [(&a, 2), (&b, 5)] {
        let mut sn = request(ActionType::Snooze, std::slice::from_ref(c));
        sn.snooze_until = Some(T0.checked_add(Duration::from_hours(hours)).unwrap());
        h.engine.perform_action(sn).await.unwrap();
    }
    let inbox = h.conversations(ViewId::Inbox, Some(&id)).await;
    assert!(!inbox.iter().any(|c| c.id == a || c.id == b));
    assert_eq!(h.conversations(ViewId::Snoozed, Some(&id)).await.len(), 2);
    eventually("one timer for all snoozes", || async {
        h.clock.pending_timers() == 1
    })
    .await;
    assert_eq!(
        h.clock.next_deadline(),
        T0.checked_add(Duration::from_hours(2))
    );
    h.advance(Duration::from_mins(119), Duration::from_mins(7))
        .await;
    assert!(h.conversation(&a).await.unwrap().snoozed_until.is_some());
    h.advance(Duration::from_mins(2), Duration::from_mins(1))
        .await;
    eventually("woken", || async {
        let c = a.clone();
        h.store
            .read(move |rx| rx.snoozes().active(&c))
            .await
            .unwrap()
            .is_none()
    })
    .await;
    assert!(
        h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == a)
    );
    // Down while b comes due; it wakes right after the restart.
    h.engine.stop().await;
    h.clock.advance(Duration::from_hours(10));
    h.restart().await;
    h.start().await;
    eventually("overdue woken at startup", || async {
        let c = b.clone();
        h.store
            .read(move |rx| rx.snoozes().active(&c))
            .await
            .unwrap()
            .is_none()
    })
    .await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_mail_and_manual_moves_cancel_a_snooze() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let convs = h.conversations(ViewId::Inbox, Some(&id)).await;
    let (a, b) = (convs[0].id.clone(), convs[1].id.clone());
    for c in [&a, &b] {
        let mut sn = request(ActionType::Snooze, std::slice::from_ref(c));
        sn.snooze_until = Some(T0.checked_add(Duration::from_hours(24)).unwrap());
        h.engine.perform_action(sn).await.unwrap();
    }
    // A reply on a arrives: the snooze ends, the conversation is back.
    let parent_key = h.states(&a).await.last().unwrap().provider_key.clone();
    let parent = server.message(&parent_key).unwrap();
    let parent_id = parent.headers.message_id.clone().unwrap();
    let raw = offtray_testkit::mail::compose(&offtray_testkit::mail::Compose {
        message_id: "<reply-while-snoozed@example.org>",
        date_ms: T0.as_millis(),
        from: &addr("friend@example.org"),
        to: &[server.owner()],
        subject: "Re: something",
        text: "Answer.",
        in_reply_to: Some(&parent_id),
        references: std::slice::from_ref(&parent_id),
    });
    server
        .deliver(raw.into(), &DeliverOptions::default())
        .unwrap();
    eventually("snooze cancelled by new mail", || async {
        h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == a)
    })
    .await;
    let c = a.clone();
    assert!(
        h.store
            .read(move |rx| rx.snoozes().active(&c))
            .await
            .unwrap()
            .is_none()
    );
    // Done on b cancels its snooze too.
    h.action(ActionType::Done, std::slice::from_ref(&b)).await;
    let c = b.clone();
    assert!(
        h.store
            .read(move |rx| rx.snoozes().active(&c))
            .await
            .unwrap()
            .is_none()
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snooze_across_a_dst_boundary_wakes_at_the_local_time() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    h.store
        .transaction(|tx| {
            tx.preferences()
                .patch(offtray_contracts::domain::PreferencesPatch {
                    timezone: Some("America/New_York".to_owned()),
                    ..Default::default()
                })
        })
        .await
        .unwrap();
    // Saturday before the US switch to daylight time (2027-03-14 02:00 local).
    let saturday_noon = Instant::parse("2027-03-13T17:00:00.000Z").unwrap();
    h.clock.set(saturday_noon);
    settle().await;
    // "Tomorrow 08:00" in New York is 12:00 UTC (EDT), not 13:00 (EST + 24 h).
    let (wake, _) = offtray_mail::time::resolve_local(
        offtray_mail::time::LocalDateTime {
            year: 2027,
            month: 3,
            day: 14,
            hour: 8,
            minute: 0,
        },
        "America/New_York",
        offtray_mail::time::Disambiguation::Compatible,
    )
    .unwrap();
    assert_eq!(wake, Instant::parse("2027-03-14T12:00:00.000Z").unwrap());
    let conv = h.conversations(ViewId::Inbox, Some(&id)).await[0]
        .id
        .clone();
    let mut sn = request(ActionType::Snooze, std::slice::from_ref(&conv));
    sn.snooze_until = Some(wake);
    h.engine.perform_action(sn).await.unwrap();
    let c = conv.clone();
    let stored = h
        .store
        .read(move |rx| rx.snoozes().active(&c))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.timezone, "America/New_York");
    assert_eq!(stored.wake_at, wake);
    h.clock
        .set(Instant::parse("2027-03-14T11:59:00.000Z").unwrap());
    settle().await;
    assert!(h.conversation(&conv).await.unwrap().snoozed_until.is_some());
    h.clock.set(wake);
    eventually("woken at 08:00 EDT", || async {
        let c = conv.clone();
        h.store
            .read(move |rx| rx.snoozes().active(&c))
            .await
            .unwrap()
            .is_none()
    })
    .await;
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn done_then_a_reply_brings_the_conversation_back() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let conv = inbox_conv(&h, &id, 1).await;
    h.action(ActionType::Done, std::slice::from_ref(&conv))
        .await;
    settled(&h, &id, &server).await;
    assert!(
        !h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv)
    );
    let archived: Vec<_> = h.states(&conv).await;
    let parent = server
        .message(&archived.last().unwrap().provider_key)
        .unwrap();
    let parent_id = parent.headers.message_id.clone().unwrap();
    let raw = offtray_testkit::mail::compose(&offtray_testkit::mail::Compose {
        message_id: "<reply-after-done@example.org>",
        date_ms: T0.as_millis(),
        from: &addr("friend@example.org"),
        to: &[server.owner()],
        subject: "Re: follow-up",
        text: "One more thing.",
        in_reply_to: Some(&parent_id),
        references: std::slice::from_ref(&parent_id),
    });
    server
        .deliver(raw.into(), &DeliverOptions::default())
        .unwrap();
    h.synced(&id, &server).await;
    assert!(
        h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv)
    );
    // The earlier messages stay archived; only the reply is in the inbox.
    let states = h.states(&conv).await;
    let inbox = states
        .iter()
        .filter(|s| s.placement == offtray_storage::repos::Placement::Inbox)
        .count();
    assert_eq!(inbox, 1);
    h.engine.stop().await;
}
