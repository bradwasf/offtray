//! Drafts (revision conflicts, attachments), idempotent operations, the
//! mutation outbox, send jobs (atomic claim under real multi-process
//! contention, crash recovery to `unknown`) and snoozes across restarts.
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

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use std::time::Duration;

use common::{
    HOUR, T0, TestClock, TestStore, at, hex, identity, labels_account, msg, open_test_store,
    options,
};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::domain::{DraftContent, DraftKind, DraftSyncState, OutboxStatus};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::ids::{
    AccountId, ConversationId, DraftId, IdentityId, OperationId, OutboxId,
};
use offtray_storage::repos::drafts::{DraftUpdate, NewDraft};
use offtray_storage::repos::messages::UpsertOptions;
use offtray_storage::repos::queues::{
    InitialSendStatus, MutationStatus, NewMutation, NewSendJob, UnknownResolution,
};
use offtray_storage::{StorageError, Store};
use serde_json::json;

async fn with_identity(t: &TestStore) -> (AccountId, IdentityId) {
    t.w(|tx| {
        let a = labels_account(tx, "a");
        let ident = tx
            .accounts()
            .set_identities(&a, &[identity("me@example.com")])?
            .remove(0);
        Ok((a, ident.id))
    })
    .await
}

fn content(identity: &IdentityId, subject: &str) -> DraftContent {
    DraftContent {
        identity_id: identity.clone(),
        to: Vec::new(),
        cc: Vec::new(),
        bcc: Vec::new(),
        subject: subject.to_owned(),
        body_text: "x".to_owned(),
        body_html: None,
    }
}

#[tokio::test]
async fn draft_revision_conflict_returns_the_current_draft() {
    let t = open_test_store().await;
    let (a, ident) = with_identity(&t).await;
    t.w(move |tx| {
        let mut nd = NewDraft::new(a.clone(), DraftKind::New, ident.clone());
        nd.subject = "v1".into();
        let d = tx.drafts().create(nd)?;
        assert_eq!(d.revision, 1);
        let DraftUpdate::Updated(v2) =
            tx.drafts().update(&d.id, 1, &content(&ident, "v2"), None)?
        else {
            panic!("expected update");
        };
        assert_eq!(v2.revision, 2);
        let DraftUpdate::Conflict(current) =
            tx.drafts()
                .update(&d.id, 1, &content(&ident, "lost update"), None)?
        else {
            panic!("expected conflict");
        };
        assert_eq!((current.subject.as_str(), current.revision), ("v2", 2));
        assert_eq!(tx.drafts().get(&d.id, None)?.unwrap().subject, "v2");
        assert_eq!(
            tx.drafts().update(
                &DraftId::new("nope").unwrap(),
                1,
                &content(&ident, "x"),
                None
            )?,
            DraftUpdate::NotFound
        );
        // Over-long content is refused by the contracts' limits.
        let mut big = content(&ident, "x");
        big.subject = "s".repeat(999);
        assert!(matches!(
            tx.drafts().update(&d.id, 2, &big, None),
            Err(StorageError::Validation(_))
        ));
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn drafts_are_scoped_and_validate_identity_and_source_message() {
    let t = open_test_store().await;
    let (a, ident) = with_identity(&t).await;
    t.w(move |tx| {
        let b = labels_account(tx, "b");
        let d = tx
            .drafts()
            .create(NewDraft::new(a.clone(), DraftKind::New, ident.clone()))?;
        assert!(tx.drafts().get(&d.id, Some(&b))?.is_none());
        assert!(!tx.drafts().delete(&d.id, Some(&b))?);
        assert!(matches!(
            tx.drafts()
                .create(NewDraft::new(b.clone(), DraftKind::New, ident.clone())),
            Err(StorageError::Validation(_))
        ));
        let foreign = tx
            .messages()
            .upsert(&b, &msg("f").build(), &UpsertOptions::default())?;
        let mut nd = NewDraft::new(a.clone(), DraftKind::Reply, ident.clone());
        nd.in_reply_to_message_id = Some(foreign.message_id);
        assert!(matches!(
            tx.drafts().create(nd),
            Err(StorageError::NotFound("message"))
        ));
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn draft_attachments_are_blobs_deleted_with_the_draft() {
    let t = open_test_store().await;
    let (a, ident) = with_identity(&t).await;
    let a2 = a.clone();
    let d = t
        .w(move |tx| tx.drafts().create(NewDraft::new(a2, DraftKind::New, ident)))
        .await;
    let att = t
        .store
        .add_draft_attachment(
            d.id.clone(),
            Some(a.clone()),
            "x.bin".into(),
            "application/octet-stream".into(),
            vec![7u8; 600_000],
        )
        .await
        .unwrap();
    let (did, a2) = (d.id.clone(), a.clone());
    let (draft, usage, blobs) = t
        .r(move |rx| {
            Ok((
                rx.drafts().get(&did, None)?.unwrap(),
                rx.blobs().usage(Some(&a2))?,
                rx.drafts().attachment_blobs(&did, None)?,
            ))
        })
        .await;
    assert_eq!(draft.attachments, vec![att]);
    assert_eq!(draft.revision, 1);
    assert_eq!((usage.count, usage.bytes), (1, 600_000));
    assert_eq!(
        t.store.read_blob(&blobs[0].1, 1 << 20).await.unwrap(),
        vec![7u8; 600_000]
    );
    // Attaching to another account's draft is refused and leaves no blob.
    let other = t
        .store
        .add_draft_attachment(
            d.id.clone(),
            Some(AccountId::new("other").unwrap()),
            "y".into(),
            "text/plain".into(),
            vec![1],
        )
        .await;
    assert!(matches!(other, Err(StorageError::NotFound("draft"))));
    let did = d.id.clone();
    t.w(move |tx| tx.drafts().delete(&did, None)).await;
    let a2 = a.clone();
    let usage = t.r(move |rx| rx.blobs().usage(Some(&a2))).await;
    assert_eq!((usage.count, usage.bytes), (0, 0));
    assert!(common::files_in(&t.data_dir.join("blobs")).is_empty());
}

async fn conv_drafts(t: &common::TestStore, conv: &ConversationId) -> u64 {
    let c = conv.clone();
    t.r(move |rx| rx.conversations().get(&c, None))
        .await
        .unwrap()
        .draft_count
}

#[tokio::test]
async fn a_reply_draft_counts_towards_its_conversation_once() {
    // ADR 0023: the local draft is always counted; its provider copy is not
    // counted again once the draft holds it.
    let t = open_test_store().await;
    let (a, ident) = with_identity(&t).await;
    let a2 = a.clone();
    let (conv, draft) = t
        .w(move |tx| {
            let m = tx.messages().upsert(
                &a2,
                &msg("m").thread("t1").build(),
                &UpsertOptions::default(),
            )?;
            let mut nd = NewDraft::new(a2.clone(), DraftKind::Reply, ident);
            nd.in_reply_to_message_id = Some(m.message_id);
            Ok((m.conversation_id, tx.drafts().create(nd)?.id))
        })
        .await;
    assert_eq!(conv_drafts(&t, &conv).await, 1);
    assert_eq!(
        t.store.view_counts().await.unwrap().totals[&ViewId::Drafts],
        1
    );
    let d = draft.clone();
    t.w(move |tx| {
        tx.drafts()
            .set_sync_state(&d, DraftSyncState::Synced, Some(Some("r-123")))
    })
    .await;
    // The provider copy arrives through sync in the same conversation.
    let a2 = a.clone();
    t.w(move |tx| {
        tx.messages().upsert(
            &a2,
            &msg("r-123").thread("t1").mailboxes(&["DRAFTS"]).build(),
            &UpsertOptions::default(),
        )?;
        Ok(())
    })
    .await;
    let d = draft.clone();
    let key = t
        .r(move |rx| Ok(rx.drafts().threading(&d, None)?.unwrap().provider_draft_key))
        .await;
    assert_eq!(conv_drafts(&t, &conv).await, 1);
    assert_eq!(
        t.store.view_counts().await.unwrap().totals[&ViewId::Drafts],
        1
    );
    assert_eq!(key.as_deref(), Some("r-123"));
}

#[tokio::test]
async fn replaying_an_operation_returns_the_stored_result() {
    let t = open_test_store().await;
    let op = OperationId::new("op-1").unwrap();
    let o = op.clone();
    let first = t
        .w(move |tx| {
            tx.operations().run_once(&o, "action", Some("fp-1"), |_| {
                Ok::<_, StorageError>(json!({"status": "queued", "n": 1}))
            })
        })
        .await;
    assert_eq!(first, (json!({"status": "queued", "n": 1}), false));
    let o = op.clone();
    let second = t
        .w(move |tx| {
            tx.operations().run_once(
                &o,
                "action",
                Some("fp-1"),
                |_| -> Result<serde_json::Value, StorageError> { panic!("must not run again") },
            )
        })
        .await;
    assert_eq!(second, (json!({"status": "queued", "n": 1}), true));
    let o = op.clone();
    let conflict = t
        .store
        .transaction(move |tx| {
            tx.operations()
                .run_once(&o, "action", Some("fp-other"), |_| Ok::<_, StorageError>(1))
        })
        .await;
    assert!(matches!(conflict, Err(StorageError::IdempotencyConflict)));
    let o = op.clone();
    t.w(move |tx| {
        tx.operations()
            .update_result(&o, &json!({"status": "applied"}))
    })
    .await;
    let o = op.clone();
    assert_eq!(
        t.r(move |rx| rx.operations().get(&o)).await.unwrap().1,
        json!({"status": "applied"})
    );
}

#[tokio::test]
async fn a_failing_operation_stores_nothing_and_can_be_retried() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let op = OperationId::new("op-2").unwrap();
    let (o, a2) = (op.clone(), a.clone());
    // The caller handles the error and commits the rest of its transaction:
    // the operation's own side effects are rolled back by its savepoint.
    let outer = t
        .w(move |tx| {
            let r = tx.operations().run_once(&o, "action", None, |tx| {
                tx.messages().upsert(
                    &a2,
                    &msg("side-effect").build(),
                    &UpsertOptions::default(),
                )?;
                Err::<i64, _>(StorageError::InvalidState("boom"))
            });
            assert!(r.is_err());
            tx.messages()
                .upsert(&a2, &msg("kept").build(), &UpsertOptions::default())?;
            Ok(())
        })
        .await;
    let _ = outer;
    let (o, a2) = (op.clone(), a.clone());
    t.r(move |rx| {
        assert!(rx.operations().get(&o)?.is_none());
        assert!(rx.messages().id_by_key(&a2, "side-effect")?.is_none());
        assert!(rx.messages().id_by_key(&a2, "kept")?.is_some());
        Ok(())
    })
    .await;
    let o = op.clone();
    let again = t
        .w(move |tx| {
            tx.operations()
                .run_once(&o, "action", None, |_| Ok::<_, StorageError>(42))
        })
        .await;
    assert_eq!(again, (42, false));
}

fn mutation(op: &str, account: &AccountId, kind: &str, convs: Vec<ConversationId>) -> NewMutation {
    NewMutation {
        operation_id: OperationId::new(op).unwrap(),
        account_id: account.clone(),
        kind: kind.into(),
        payload: json!({ "keys": ["k"] }),
        undo: Some(json!({ "type": "restore_to_inbox" })),
        conversation_ids: convs,
        not_before: None,
    }
}

#[tokio::test]
async fn the_mutation_outbox_is_fifo_and_single_flight_per_account() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let a2 = a.clone();
    let (b, conv, m1, m2, mb) = t
        .w(move |tx| {
            let b = labels_account(tx, "b");
            let conv = tx
                .messages()
                .upsert(&a2, &msg("m").build(), &UpsertOptions::default())?
                .conversation_id;
            let m1 = tx
                .mutations()
                .enqueue(&mutation("o1", &a2, "archive", vec![conv.clone()]))?;
            let m2 = tx
                .mutations()
                .enqueue(&mutation("o2", &a2, "star", vec![]))?;
            let mb = tx
                .mutations()
                .enqueue(&mutation("o3", &b, "star", vec![]))?;
            // A conversation of another account is refused.
            assert!(
                tx.mutations()
                    .enqueue(&mutation("o4", &b, "x", vec![conv.clone()]))
                    .is_err()
            );
            Ok((b, conv, m1.id, m2.id, mb.id))
        })
        .await;
    let c = conv.clone();
    assert!(
        t.r(move |rx| rx.conversations().get(&c, None))
            .await
            .unwrap()
            .pending
    );
    let (a2, b2, m1c, mbc) = (a.clone(), b.clone(), m1.clone(), mb.clone());
    t.w(move |tx| {
        let c1 = tx.mutations().claim_next(&a2)?.unwrap();
        assert_eq!(c1.id, m1c);
        assert_eq!(c1.undo, Some(json!({ "type": "restore_to_inbox" })));
        assert!(tx.mutations().claim_next(&a2)?.is_none()); // single flight
        assert_eq!(tx.mutations().claim_next(&b2)?.unwrap().id, mbc); // accounts are independent
        tx.mutations().fail(
            &m1c,
            ErrorCategory::Transient,
            "timeout",
            Some(at(tx.now().as_millis() + 5000)),
        )?;
        Ok(())
    })
    .await;
    let a2 = a.clone();
    assert!(
        t.w(move |tx| tx.mutations().claim_next(&a2))
            .await
            .is_none()
    ); // m1 first and not yet due
    t.clock.advance(5000);
    let (a2, m1c, m2c) = (a.clone(), m1.clone(), m2.clone());
    t.w(move |tx| {
        let retry = tx.mutations().claim_next(&a2)?.unwrap();
        assert_eq!((retry.id.as_str(), retry.attempts), (m1c.as_str(), 2));
        tx.mutations()
            .fail(&m1c, ErrorCategory::Permanent, "rejected", None)?;
        Ok(())
    })
    .await;
    let c = conv.clone();
    let s = t
        .r(move |rx| rx.conversations().get(&c, None))
        .await
        .unwrap();
    assert!(!s.pending && s.failed);
    let (a2, m1c, m2c2) = (a.clone(), m1.clone(), m2c.clone());
    t.w(move |tx| {
        assert_eq!(
            tx.mutations()
                .list_failed(Some(&a2))?
                .iter()
                .map(|m| m.id.clone())
                .collect::<Vec<_>>(),
            vec![m1c]
        );
        assert_eq!(tx.mutations().claim_next(&a2)?.unwrap().id, m2c2);
        tx.mutations().complete(&m2c2)?;
        assert!(matches!(
            tx.mutations().complete(&m2c2),
            Err(StorageError::InvalidState(_))
        ));
        let counts = tx.mutations().counts(Some(&a2))?;
        assert_eq!((counts.queued, counts.in_flight, counts.failed), (0, 0, 1));
        let st = tx.sync().state(&a2)?;
        assert_eq!((st.pending_mutations, st.failed_mutations), (0, 1));
        assert_eq!(
            tx.mutations().get(&m2c2)?.unwrap().status,
            MutationStatus::Applied
        );
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn in_flight_mutations_return_to_the_queue_after_a_restart() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let a2 = a.clone();
    t.w(move |tx| {
        tx.mutations().enqueue(&mutation("o1", &a2, "x", vec![]))?;
        assert!(tx.mutations().claim_next(&a2)?.is_some());
        Ok(())
    })
    .await;
    t.store.close().await.unwrap();
    let again = t.open_again().await;
    let a2 = a.clone();
    let (n, attempts) = again
        .transaction(move |tx| {
            let n = tx.mutations().recover_in_flight()?;
            Ok::<_, StorageError>((n, tx.mutations().claim_next(&a2)?.unwrap().attempts))
        })
        .await
        .unwrap();
    assert_eq!((n, attempts), (1, 2));
}

fn send_job(account: &AccountId, key: &str, send_at: i64) -> NewSendJob {
    NewSendJob {
        idempotency_key: OperationId::new(key).unwrap(),
        account_id: account.clone(),
        draft_id: None,
        send_at: at(send_at),
        status: InitialSendStatus::UndoWindow,
        subject: "Synthetic".into(),
        recipient_count: 1,
        identity_id: None,
        rfc_message_id: Some(format!("<{key}@example.com>")),
        raw_blob_id: None,
        envelope: None,
    }
}

#[tokio::test]
async fn send_jobs_are_idempotent_and_follow_the_state_machine() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let now = t.clock.ms();
    let a2 = a.clone();
    let first = t
        .w(move |tx| {
            let (first, replayed) = tx.outbox().create(&send_job(&a2, "send-1", now + 10_000))?;
            assert!(!replayed);
            let (again, replayed) = tx.outbox().create(&send_job(&a2, "send-1", now + 99_000))?;
            assert!(replayed);
            assert_eq!(again.item.id, first.item.id);
            assert!(tx.outbox().claim_due()?.is_none()); // still inside the undo window
            Ok(first.item.id)
        })
        .await;
    assert_eq!(
        t.store.view_counts().await.unwrap().unified[&ViewId::Scheduled],
        1
    );
    assert_eq!(
        t.store.view_counts().await.unwrap().totals[&ViewId::Scheduled],
        1
    );
    t.clock.advance(10_000);
    let (a2, id) = (a.clone(), first.clone());
    t.w(move |tx| {
        let claimed = tx.outbox().claim_due()?.unwrap();
        assert_eq!(claimed.item.status, OutboxStatus::Sending);
        assert_eq!(claimed.attempts, 1);
        assert!(tx.outbox().cancel(&id, None)?.is_none()); // too late to undo
        assert!(matches!(
            tx.outbox().mark_sent(&id, "wrong-token"),
            Err(StorageError::InvalidState(_))
        ));
        let sent = tx
            .outbox()
            .mark_sent(&id, claimed.claim_token.as_deref().unwrap())?;
        assert_eq!(sent.item.status, OutboxStatus::Sent);
        // Undo inside the window.
        let (second, _) =
            tx.outbox()
                .create(&send_job(&a2, "send-2", tx.now().as_millis() + 10_000))?;
        assert_eq!(
            tx.outbox()
                .cancel(&second.item.id, None)?
                .unwrap()
                .item
                .status,
            OutboxStatus::Cancelled
        );
        assert!(matches!(
            tx.outbox().cancel(&OutboxId::new("missing").unwrap(), None),
            Err(StorageError::NotFound(_))
        ));
        // The same key for another draft is a conflict.
        let mut other = send_job(&a2, "send-2", 0);
        other.draft_id = Some(DraftId::new("someone-else").unwrap());
        assert!(matches!(
            tx.outbox().create(&other),
            Err(StorageError::IdempotencyConflict)
        ));
        assert_eq!(tx.outbox().list(Some(&a2), false)?.len(), 0);
        assert_eq!(tx.outbox().list(Some(&a2), true)?.len(), 2);
        assert_eq!(tx.outbox().pending_count()?, 0);
        Ok(())
    })
    .await;
    let item = t
        .r(move |rx| rx.outbox().get(&first, None))
        .await
        .unwrap()
        .item;
    use offtray_contracts::validate::Validate;
    item.validate().unwrap();
    assert!(!format!("{:?}", t.r(|rx| rx.outbox().list(None, true)).await).contains("Synthetic"));
}

#[tokio::test]
async fn exactly_one_connection_wins_each_claim() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let now = t.clock.ms();
    let jobs = 80;
    let a2 = a.clone();
    t.w(move |tx| {
        for i in 0..jobs {
            tx.outbox()
                .create(&send_job(&a2, &format!("conn-{i}"), now - 1000))?;
        }
        Ok(())
    })
    .await;
    // Four independent stores (four writer connections) race on a multi-thread runtime.
    let mut stores = vec![t.store.clone()];
    for _ in 0..3 {
        stores.push(t.open_again().await);
    }
    let handles: Vec<_> = stores
        .into_iter()
        .map(|s| {
            tokio::spawn(async move {
                let mut won = Vec::new();
                while let Some(job) = s.transaction(|tx| tx.outbox().claim_due()).await.unwrap() {
                    won.push(job.item.id.to_string());
                }
                won
            })
        })
        .collect();
    let mut all = Vec::new();
    for h in handles {
        all.extend(h.await.unwrap());
    }
    assert_eq!(all.len(), jobs);
    assert_eq!(all.iter().collect::<HashSet<_>>().len(), jobs);
}

/* --------------------------------------------- multi-process contention */

const WORKER_ENV: &str = "OFFTRAY_STORAGE_TEST_WORKER";

/// Worker entry point: does nothing unless re-executed by a test below with
/// `OFFTRAY_STORAGE_TEST_WORKER` set (the variable only names the role; the
/// keys arrive on stdin, never in argv or the environment).
#[test]
fn storage_worker_process() {
    let Some(mode) = std::env::var_os(WORKER_ENV) else {
        return;
    };
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let parts: Vec<&str> = input.trim().split('\t').collect();
    let data_dir = PathBuf::from(parts[0]);
    let unhex = |s: &str| -> [u8; 32] {
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        k
    };
    let (db_key, blob_key) = (unhex(parts[1]), unhex(parts[2]));
    let start_at: u128 = parts[3].parse().unwrap();
    let now: i64 = parts[4].parse().unwrap();
    let out = PathBuf::from(parts[5]);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async move {
        let clock = TestClock::new(now);
        let store = Store::open(options(&data_dir, &db_key, &blob_key, &clock))
            .await
            .unwrap();
        // Start together.
        loop {
            let wall = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis();
            if wall >= start_at {
                break;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        if mode == "claim-then-abort" {
            let job = store
                .transaction(|tx| tx.outbox().claim_due())
                .await
                .unwrap()
                .unwrap();
            std::fs::write(&out, job.item.id.as_str()).unwrap();
            // Die without recording an outcome and without closing anything.
            std::process::abort();
        }
        let mut won = Vec::new();
        while let Some(job) = store
            .transaction(|tx| tx.outbox().claim_due())
            .await
            .unwrap()
        {
            won.push(job.item.id.to_string());
            // "Send" (outside any transaction), then record the outcome, as
            // the real send pipeline does.
            tokio::time::sleep(Duration::from_millis(5)).await;
            let token = job.claim_token.clone().unwrap();
            store
                .transaction(move |tx| tx.outbox().mark_sent(&job.item.id, &token))
                .await
                .unwrap();
        }
        std::fs::write(&out, won.join("\n")).unwrap();
    });
}

fn spawn_worker(
    t: &TestStore,
    mode: &str,
    start_at: u128,
    out: &std::path::Path,
) -> std::process::Child {
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["storage_worker_process", "--exact", "--test-threads=1"])
        .env(WORKER_ENV, mode)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let line = format!(
        "{}\t{}\t{}\t{}\t{}\t{}\n",
        t.data_dir.display(),
        hex(&t.db_key),
        hex(&t.blob_key),
        start_at,
        t.clock.ms(),
        out.display()
    );
    child
        .stdin
        .take()
        .unwrap()
        .write_all(line.as_bytes())
        .unwrap();
    child
}

#[tokio::test(flavor = "multi_thread")]
async fn under_real_multi_process_contention_every_job_is_claimed_exactly_once() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let jobs = 60;
    let now = t.clock.ms();
    let a2 = a.clone();
    t.w(move |tx| {
        for i in 0..jobs {
            tx.outbox()
                .create(&send_job(&a2, &format!("race-{i}"), now - 1000))?;
        }
        Ok(())
    })
    .await;
    t.store
        .checkpoint(offtray_storage::CheckpointMode::Truncate)
        .await
        .unwrap();
    let start_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis()
        + 1500;
    let outs: Vec<PathBuf> = (0..4)
        .map(|i| t.dir.path().join(format!("worker-{i}.txt")))
        .collect();
    let children: Vec<_> = outs
        .iter()
        .map(|o| spawn_worker(&t, "claim", start_at, o))
        .collect();
    for mut c in children {
        let status = c.wait().unwrap();
        if !status.success() {
            let mut err = String::new();
            c.stderr.take().unwrap().read_to_string(&mut err).unwrap();
            panic!("worker failed: {status} {err}");
        }
    }
    let results: Vec<Vec<String>> = outs
        .iter()
        .map(|o| {
            std::fs::read_to_string(o)
                .unwrap()
                .lines()
                .filter(|l| !l.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .collect();
    let all: Vec<&String> = results.iter().flatten().collect();
    assert_eq!(all.len(), jobs);
    assert_eq!(all.iter().collect::<HashSet<_>>().len(), jobs);
    let winners = results.iter().filter(|r| !r.is_empty()).count();
    eprintln!(
        "multi-process claim: {} workers won jobs: {:?}",
        winners,
        results.iter().map(Vec::len).collect::<Vec<_>>()
    );
    assert!(winners >= 2, "the workers must really contend");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_process_that_dies_while_sending_leaves_the_job_unknown_never_retried() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let now = t.clock.ms();
    let a2 = a.clone();
    t.w(move |tx| {
        tx.outbox()
            .create(&send_job(&a2, "crash", now - 1))
            .map(|_| ())
    })
    .await;
    let out = t.dir.path().join("crashed.txt");
    let start = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis();
    let status = spawn_worker(&t, "claim-then-abort", start, &out)
        .wait()
        .unwrap();
    assert!(!status.success(), "the worker aborts after claiming");
    let id = OutboxId::new(std::fs::read_to_string(&out).unwrap()).unwrap();
    // The committed `sending` state survived the crash of its process.
    t.store.close().await.unwrap();
    let again = t.open_again().await;
    let i = id.clone();
    let recovered = again
        .transaction(move |tx| {
            assert_eq!(
                tx.outbox().get(&i, None)?.unwrap().item.status,
                OutboxStatus::Sending
            );
            tx.outbox().recover_interrupted(Duration::ZERO)
        })
        .await
        .unwrap();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].item.status, OutboxStatus::Unknown);
    assert_eq!(
        recovered[0].item.error_category,
        Some(ErrorCategory::Ambiguous)
    );
    t.clock.advance(HOUR);
    let i = id.clone();
    again
        .transaction(move |tx| {
            assert!(tx.outbox().claim_due()?.is_none());
            assert!(matches!(
                tx.outbox().retry_failed(&i, None),
                Err(StorageError::InvalidState(_))
            ));
            assert_eq!(
                tx.outbox()
                    .resolve_unknown(&i, UnknownResolution::Sent)?
                    .item
                    .status,
                OutboxStatus::Sent
            );
            Ok::<_, StorageError>(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn stale_claims_only_are_recovered_while_workers_run() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let now = t.clock.ms();
    let a2 = a.clone();
    t.w(move |tx| {
        tx.outbox().create(&send_job(&a2, "fresh", now - 1))?;
        tx.outbox().claim_due()?.unwrap();
        assert!(
            tx.outbox()
                .recover_interrupted(Duration::from_secs(60))?
                .is_empty()
        );
        Ok(())
    })
    .await;
    t.clock.advance(120_000);
    let n = t
        .w(|tx| tx.outbox().recover_interrupted(Duration::from_secs(60)))
        .await;
    assert_eq!(n.len(), 1);
}

#[tokio::test]
async fn a_definite_failure_is_retried_only_explicitly() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let now = t.clock.ms();
    t.w(move |tx| {
        let (j, _) = tx.outbox().create(&send_job(&a, "fail", now))?;
        let c = tx.outbox().claim_due()?.unwrap();
        tx.outbox().mark_failed(
            &j.item.id,
            c.claim_token.as_deref().unwrap(),
            ErrorCategory::Permanent,
            "rejected",
        )?;
        assert!(tx.outbox().claim_due()?.is_none());
        assert_eq!(
            tx.outbox().retry_failed(&j.item.id, None)?.item.status,
            OutboxStatus::Scheduled
        );
        assert_eq!(tx.outbox().claim_due()?.unwrap().attempts, 2);
        Ok(())
    })
    .await;
}

#[tokio::test]
async fn due_snoozes_are_listed_after_a_restart() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let now = t.clock.ms();
    let (c1, c2) = t
        .w(move |tx| {
            let c1 = tx
                .messages()
                .upsert(&a, &msg("s1").build(), &UpsertOptions::default())?
                .conversation_id;
            let c2 = tx
                .messages()
                .upsert(&a, &msg("s2").build(), &UpsertOptions::default())?
                .conversation_id;
            tx.snoozes()
                .snooze(&c1, at(now + HOUR), "America/New_York", None)?;
            tx.snoozes().snooze(&c2, at(now + 48 * HOUR), "UTC", None)?;
            assert!(tx.snoozes().list_due(None)?.is_empty());
            assert_eq!(tx.snoozes().next_wake_at()?, Some(at(now + HOUR)));
            Ok((c1, c2))
        })
        .await;
    t.store.close().await.unwrap();
    // Restart two hours later.
    let later = TestClock::new(now + 2 * HOUR);
    let again = Store::open(options(&t.data_dir, &t.db_key, &t.blob_key, &later))
        .await
        .unwrap();
    let due = again.read(|rx| rx.snoozes().list_due(None)).await.unwrap();
    assert_eq!(due.len(), 1);
    assert_eq!(
        (due[0].conversation_id.clone(), due[0].timezone.as_str()),
        (c1.clone(), "America/New_York")
    );
    let inbox = again
        .list_conversations(ConversationListQuery {
            view: Some(ViewId::Inbox),
            ..ConversationListQuery::default()
        })
        .await
        .unwrap();
    assert!(inbox.items.iter().any(|i| i.id == c1));
    let sid = due[0].id.clone();
    let c2b = c2.clone();
    again
        .transaction(move |tx| {
            assert!(tx.snoozes().mark_woken(&sid)?);
            assert!(!tx.snoozes().mark_woken(&sid)?);
            assert!(tx.snoozes().list_due(None)?.is_empty());
            let snoozed = tx.conversations().list(&ConversationListQuery {
                view: Some(ViewId::Snoozed),
                ..ConversationListQuery::default()
            })?;
            assert_eq!(
                snoozed
                    .items
                    .iter()
                    .map(|i| i.id.clone())
                    .collect::<Vec<_>>(),
                vec![c2b.clone()]
            );
            assert!(tx.snoozes().cancel(&c2b, None)?);
            Ok::<_, StorageError>(())
        })
        .await
        .unwrap();
    let snoozed = again
        .list_conversations(ConversationListQuery {
            view: Some(ViewId::Snoozed),
            ..ConversationListQuery::default()
        })
        .await
        .unwrap();
    assert!(snoozed.items.is_empty());
    let _ = T0;
}

/// The owner's resolution of uncertain or held sends, and the raw message of
/// a finished send released (it is no longer needed for reconciliation).
#[tokio::test]
async fn unknown_and_held_sends_are_restored_and_raw_blobs_released() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let now = t.clock.ms();
    let sealed = t
        .store
        .seal_blob(
            Some(a.clone()),
            offtray_storage::BlobKind::RawMessage,
            b"From: x\r\n\r\nraw".to_vec(),
        )
        .await
        .unwrap();
    let blob = sealed.id().clone();
    let (a2, b2) = (a.clone(), blob.clone());
    t.w(move |tx| {
        tx.blobs().register_sealed(&sealed)?;
        let mut job = send_job(&a2, "unk", now);
        job.raw_blob_id = Some(b2.clone());
        let (j, _) = tx.outbox().create(&job)?;
        // A job that may still be sent keeps its raw message.
        assert!(matches!(
            tx.outbox().release_raw_blob(&j.item.id),
            Err(StorageError::InvalidState(_))
        ));
        let c = tx.outbox().claim_due()?.unwrap();
        tx.outbox().mark_unknown(
            &j.item.id,
            c.claim_token.as_deref().unwrap(),
            ErrorCategory::Ambiguous,
            "uncertain",
        )?;
        let restored = tx.outbox().restore(&j.item.id)?;
        assert_eq!(restored.item.status, OutboxStatus::Cancelled);
        assert!(matches!(
            tx.outbox().restore(&j.item.id),
            Err(StorageError::InvalidState(_))
        ));
        assert!(tx.outbox().release_raw_blob(&j.item.id)?);
        assert!(!tx.outbox().release_raw_blob(&j.item.id)?);
        assert!(tx.blobs().info(&b2)?.is_none(), "unregistered");
        assert!(
            tx.outbox()
                .get(&j.item.id, None)?
                .unwrap()
                .raw_blob_id
                .is_none()
        );
        // A held (failed) job is restorable too; a sent one is not.
        let (h, _) = tx.outbox().create(&send_job(&a2, "held", now))?;
        let c = tx.outbox().claim_due()?.unwrap();
        tx.outbox().mark_failed(
            &h.item.id,
            c.claim_token.as_deref().unwrap(),
            ErrorCategory::Permanent,
            "held",
        )?;
        assert_eq!(
            tx.outbox().restore(&h.item.id)?.item.status,
            OutboxStatus::Cancelled
        );
        let (s, _) = tx.outbox().create(&send_job(&a2, "sent", now))?;
        let c = tx.outbox().claim_due()?.unwrap();
        tx.outbox()
            .mark_sent(&s.item.id, c.claim_token.as_deref().unwrap())?;
        assert!(tx.outbox().restore(&s.item.id).is_err());
        Ok(())
    })
    .await;
}

/// Retention: only applied mutations, stored operations and security events
/// older than the cutoff go; queued and failed mutations always stay.
#[tokio::test]
async fn history_older_than_the_cutoff_is_pruned() {
    let t = open_test_store().await;
    let (a, _) = with_identity(&t).await;
    let a2 = a.clone();
    let (b, old_applied, old_failed, old_queued) = t
        .w(move |tx| {
            let b = labels_account(tx, "b");
            let applied = tx
                .mutations()
                .enqueue(&mutation("p1", &a2, "star", vec![]))?;
            assert_eq!(tx.mutations().claim_next(&a2)?.unwrap().id, applied.id);
            tx.mutations().complete(&applied.id)?;
            let failed = tx
                .mutations()
                .enqueue(&mutation("p2", &a2, "star", vec![]))?;
            assert_eq!(tx.mutations().claim_next(&a2)?.unwrap().id, failed.id);
            tx.mutations()
                .fail(&failed.id, ErrorCategory::Permanent, "rejected", None)?;
            let queued = tx
                .mutations()
                .enqueue(&mutation("p3", &b, "star", vec![]))?;
            tx.operations().run_once(
                &OperationId::new("old-op").unwrap(),
                "action",
                None,
                |_| Ok::<_, StorageError>(json!({})),
            )?;
            tx.security_events()
                .append("session_created", None, None, &serde_json::Map::new())?;
            Ok((b, applied.id, failed.id, queued.id))
        })
        .await;
    t.clock.advance(31 * common::DAY);
    let a2 = a.clone();
    let recent_applied = t
        .w(move |tx| {
            let m = tx
                .mutations()
                .enqueue(&mutation("p4", &a2, "star", vec![]))?;
            assert_eq!(tx.mutations().claim_next(&a2)?.unwrap().id, m.id);
            tx.mutations().complete(&m.id)?;
            tx.operations().run_once(
                &OperationId::new("new-op").unwrap(),
                "action",
                None,
                |_| Ok::<_, StorageError>(json!({})),
            )?;
            tx.security_events()
                .append("session_created", None, None, &serde_json::Map::new())?;
            Ok(m.id)
        })
        .await;
    let (pruned_mutations, pruned_operations, pruned_events) = t
        .w(move |tx| {
            let cutoff = at(tx.now().as_millis() - 30 * common::DAY);
            Ok((
                tx.mutations().prune_applied(cutoff)?,
                tx.operations().prune(cutoff)?,
                tx.security_events().prune(cutoff)?,
            ))
        })
        .await;
    assert_eq!(
        (pruned_mutations, pruned_operations, pruned_events),
        (1, 1, 1)
    );
    t.w(move |tx| {
        assert!(tx.mutations().get(&old_applied)?.is_none());
        assert!(tx.mutations().get(&old_failed)?.is_some(), "failed stays");
        assert!(tx.mutations().get(&old_queued)?.is_some(), "queued stays");
        assert!(tx.mutations().get(&recent_applied)?.is_some());
        assert_eq!(tx.mutations().claim_next(&b)?.unwrap().id, old_queued);
        assert!(
            tx.operations()
                .get(&OperationId::new("old-op").unwrap())?
                .is_none()
        );
        assert!(
            tx.operations()
                .get(&OperationId::new("new-op").unwrap())?
                .is_some()
        );
        assert_eq!(tx.security_events().list(10, None)?.len(), 1);
        Ok(())
    })
    .await;
}
