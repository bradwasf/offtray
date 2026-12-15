//! App-only folders (ADR 0025) through the engine: topic detection and
//! routing at ingest, no new-mail notification for skipInbox folders, and the
//! app-only `set_folder` action with its undo.
#![allow(
    // Test code: panics are the failure mechanism.
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use common::*;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::api::{ActionStatus, ActionType, ViewId};
use offtray_contracts::events::{ChangeScope, ServerEvent};
use offtray_contracts::folders::{FolderRuleKind, Topic};
use offtray_contracts::ids::{AccountId, ConversationId, FolderId, MessageId};
use offtray_provider_mock::{DeliverOptions, MockMailServer, Operation};
use offtray_storage::repos::folders::{Membership, NewFolderRule};

fn raw(from: &str, subject: &str, extra: &str) -> Vec<u8> {
    format!(
        "From: Sender <{from}>\r\nTo: owner@example.com\r\nSubject: {subject}\r\n\
         Date: Thu, 01 Jan 2026 00:00:00 +0000\r\nMessage-ID: <{subject}@example.test>\r\n\
         {extra}MIME-Version: 1.0\r\nContent-Type: text/plain; charset=utf-8\r\n\r\nHello.\r\n"
    )
    .into_bytes()
}

async fn folder(h: &Harness, name: &str, skip_inbox: bool) -> FolderId {
    let n = name.to_owned();
    h.store
        .transaction(move |tx| tx.folders().create(&n, 0, skip_inbox))
        .await
        .unwrap()
        .id
}

async fn rule(h: &Harness, f: &FolderId, kind: FolderRuleKind, value: &str) {
    let (f, v) = (f.clone(), value.to_owned());
    h.store
        .transaction(move |tx| {
            tx.folders().create_rule(
                &f,
                &NewFolderRule {
                    kind,
                    value: v,
                    account_id: None,
                    apply_to_existing: false,
                },
            )
        })
        .await
        .unwrap();
}

async fn delivered(
    h: &Harness,
    id: &AccountId,
    server: &MockMailServer,
    bytes: Vec<u8>,
) -> (MessageId, ConversationId) {
    let key = server
        .deliver(bytes.into(), &DeliverOptions::default())
        .unwrap();
    h.synced(id, server).await;
    let message = h.message_by_key(id, &key).await.unwrap();
    let conversation = h.state(&message).await.unwrap().conversation_id;
    (message, conversation)
}

async fn topic(h: &Harness, m: &MessageId) -> Option<Topic> {
    let m = m.clone();
    h.store
        .read(move |rx| rx.messages().get(&m, None))
        .await
        .unwrap()
        .unwrap()
        .topic
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ingest_detects_topics_routes_and_stays_quiet_for_skip_inbox() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    let lists = folder(&h, "Lists", true).await;
    let alerts = folder(&h, "Alerts", false).await;
    rule(&h, &lists, FolderRuleKind::Domain, "lists.example.org").await;
    rule(&h, &alerts, FolderRuleKind::Topic, "notification").await;
    let mut events = h.engine.subscribe();

    // A mailing list on a ruled domain: filed into a skipInbox folder, silently.
    let (m1, c1) = delivered(
        &h,
        &id,
        &server,
        raw(
            "dev@lists.example.org",
            "list-1",
            "List-Id: <dev.lists.example.org>\r\nList-Post: <mailto:dev@lists.example.org>\r\n",
        ),
    )
    .await;
    assert_eq!(topic(&h, &m1).await, Some(Topic::MailingList));
    assert_eq!(
        h.conversation(&c1).await.unwrap().folder_id,
        Some(lists.clone())
    );
    assert!(
        !h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == c1)
    );
    let seen = drain(&mut events);
    assert!(
        !seen
            .iter()
            .any(|e| matches!(e, ServerEvent::NewMail { .. })),
        "mail routed into a skipInbox folder must not notify"
    );
    assert!(seen.iter().any(|e| matches!(
        e,
        ServerEvent::Changed {
            scope: ChangeScope::Folders,
            ..
        }
    )));

    // A notification: filed by topic into a folder that keeps the Inbox.
    let (m2, c2) = delivered(
        &h,
        &id,
        &server,
        raw(
            "no-reply@service.example.com",
            "note-1",
            "Auto-Submitted: auto-generated\r\n",
        ),
    )
    .await;
    assert_eq!(topic(&h, &m2).await, Some(Topic::Notification));
    assert_eq!(
        h.conversation(&c2).await.unwrap().folder_id,
        Some(alerts.clone())
    );
    assert!(
        h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == c2)
    );
    wait_event(&mut events, |e| matches!(e, ServerEvent::NewMail { .. })).await;

    // Plain personal mail: no topic, no folder.
    let (m3, c3) = delivered(&h, &id, &server, raw("friend@example.net", "plain-1", "")).await;
    assert_eq!(topic(&h, &m3).await, None);
    assert_eq!(h.conversation(&c3).await.unwrap().folder_id, None);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn set_folder_is_app_only_and_undoable() {
    let h = Harness::new().await;
    h.start().await;
    let (id, server) = h.labels().await;
    h.synced(&id, &server).await;
    // Metadata sync reports idle before body prefetch finishes and the
    // worker enters its push wait. Both contribute to the call count.
    h.bodies_prefetched(&id).await;
    eventually("sync worker parked", || async {
        server.failures().calls(Operation::WaitForChanges) > 0
    })
    .await;
    let receipts = folder(&h, "Receipts", true).await;
    let conv = h
        .conversations(ViewId::Inbox, Some(&id))
        .await
        .into_iter()
        .find(|c| !c.pending)
        .unwrap()
        .id;
    let calls = Harness::calls(&server);

    // Unknown folder: not_found, nothing stored.
    let mut bad = request(ActionType::SetFolder, std::slice::from_ref(&conv));
    bad.folder_id = Some(Some(FolderId::new("fld-missing").unwrap()));
    let err = h.engine.perform_action(bad).await.unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
    // Missing folderId: validation.
    let missing = request(ActionType::SetFolder, std::slice::from_ref(&conv));
    let err = h.engine.perform_action(missing).await.unwrap_err();
    assert_eq!(err.code, ApiErrorCode::ValidationFailed);

    let mut events = h.engine.subscribe();
    let mut file = request(ActionType::SetFolder, std::slice::from_ref(&conv));
    file.folder_id = Some(Some(receipts.clone()));
    let result = h.engine.perform_action(file).await.unwrap();
    assert_eq!(result.status, ActionStatus::Applied);
    assert!(result.undoable);
    assert_eq!(
        h.conversation(&conv).await.unwrap().folder_id,
        Some(receipts.clone())
    );
    assert!(
        !h.conversations(ViewId::Inbox, Some(&id))
            .await
            .iter()
            .any(|c| c.id == conv),
        "a skipInbox folder leaves the Inbox"
    );
    assert!(drain(&mut events).iter().any(|e| matches!(
        e,
        ServerEvent::Changed {
            scope: ChangeScope::Folders,
            ..
        }
    )));
    // App-only: nothing reached the provider.
    assert_eq!(Harness::calls(&server), calls);
    assert_eq!(h.pending_mutations(&id).await, 0);

    h.engine.undo_action(&result.operation_id).await.unwrap();
    assert_eq!(h.conversation(&conv).await.unwrap().folder_id, None);
    let c = conv.clone();
    let membership = h
        .store
        .read(move |rx| rx.folders().membership(&c))
        .await
        .unwrap();
    assert_eq!(membership, None, "undo restores 'no row', not an opt-out");

    // Taking a conversation out records an opt-out, and its undo refiles it.
    let mut file = request(ActionType::SetFolder, std::slice::from_ref(&conv));
    file.folder_id = Some(Some(receipts.clone()));
    h.engine.perform_action(file).await.unwrap();
    let mut out = request(ActionType::SetFolder, std::slice::from_ref(&conv));
    out.folder_id = Some(None);
    let result = h.engine.perform_action(out).await.unwrap();
    let c = conv.clone();
    assert_eq!(
        h.store
            .read(move |rx| rx.folders().membership(&c))
            .await
            .unwrap(),
        Some(Membership::OptedOut)
    );
    h.engine.undo_action(&result.operation_id).await.unwrap();
    assert_eq!(
        h.conversation(&conv).await.unwrap().folder_id,
        Some(receipts)
    );
    assert_eq!(Harness::calls(&server), calls);
    h.engine.stop().await;
}
