//! Provider draft sync bookkeeping (ADR 0019): push schedule (debounce and
//! deadline), revision-guarded save records, the delete queue (once per
//! key, suppression marks, pruning, cascade), and Drafts counted once.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::{T0, at, identity, labels_account, msg, open_test_store};
use offtray_contracts::api::ViewId;
use offtray_contracts::domain::{DraftKind, DraftSyncState};
use offtray_contracts::ids::{AccountId, DraftId};
use offtray_storage::repos::drafts::NewDraft;
use offtray_storage::repos::messages::UpsertOptions;

async fn setup() -> (common::TestStore, AccountId, DraftId) {
    let t = open_test_store().await;
    let (a, d) = t
        .w(|tx| {
            let a = labels_account(tx, "drafts");
            let ident = tx
                .accounts()
                .set_identities(&a, &[identity("owner@example.com")])?
                .remove(0);
            let mut n = NewDraft::new(a.clone(), DraftKind::New, ident.id);
            n.subject = "Synthetic".to_owned();
            let d = tx.drafts().create(n)?;
            Ok((a, d.id))
        })
        .await;
    (t, a, d)
}

#[tokio::test]
async fn pushes_are_debounced_but_never_later_than_the_deadline() {
    let (t, a, d) = setup().await;
    let (d2, a2) = (d.clone(), a.clone());
    t.w(move |tx| {
        tx.drafts()
            .schedule_push(&d2, at(T0 + 5_000), at(T0 + 30_000))
    })
    .await;
    let i = t
        .r({
            let d = d.clone();
            move |rx| rx.drafts().sync_info(&d)
        })
        .await
        .unwrap();
    assert_eq!(i.push_after, Some(at(T0 + 5_000)));
    assert_eq!(i.sync_state, DraftSyncState::Syncing);
    // A later edit moves the save, but not past the first deadline.
    let d2 = d.clone();
    t.w(move |tx| {
        tx.drafts()
            .schedule_push(&d2, at(T0 + 28_000), at(T0 + 53_000))
    })
    .await;
    let d2 = d.clone();
    t.w(move |tx| {
        tx.drafts()
            .schedule_push(&d2, at(T0 + 33_000), at(T0 + 58_000))
    })
    .await;
    let next = t.r(move |rx| rx.drafts().next_push_at(&a2)).await;
    assert_eq!(next, Some(at(T0 + 30_000)));
    let a2 = a.clone();
    assert!(
        t.r(move |rx| rx.drafts().due_pushes(&a2, at(T0 + 29_999), 10))
            .await
            .is_empty()
    );
    let a2 = a.clone();
    assert_eq!(
        t.r(move |rx| rx.drafts().due_pushes(&a2, at(T0 + 30_000), 10))
            .await,
        vec![d.clone()]
    );
}

#[tokio::test]
async fn save_records_are_guarded_by_the_revision() {
    let (t, _a, d) = setup().await;
    // A stale revision is refused (the draft changed meanwhile).
    let d2 = d.clone();
    assert!(
        !t.w(move |tx| tx.drafts().begin_push(&d2, 7, "t", 1, "<t.1@example.com>"))
            .await
    );
    let d2 = d.clone();
    assert!(
        t.w(move |tx| tx.drafts().begin_push(&d2, 1, "t", 1, "<t.1@example.com>"))
            .await
    );
    let d2 = d.clone();
    t.w(move |tx| tx.drafts().finish_push(&d2, 1, "K1")).await;
    let d2 = d.clone();
    let draft = t.r(move |rx| rx.drafts().get(&d2, None)).await.unwrap();
    assert_eq!(draft.sync_state, DraftSyncState::Synced);
    // An edit makes it local again and clears the conflict flag.
    let d2 = d.clone();
    t.w(move |tx| {
        tx.drafts()
            .detach_provider(&d2, "u", true, at(T0))
            .map(|()| ())
    })
    .await;
    let d2 = d.clone();
    assert!(
        t.r(move |rx| rx.drafts().get(&d2, None))
            .await
            .unwrap()
            .sync_conflict
    );
    let d2 = d.clone();
    let updated = t
        .w(move |tx| {
            let cur = tx.drafts().get(&d2, None)?.unwrap();
            let mut c = cur.content();
            c.subject = "Edited".to_owned();
            tx.drafts().update(&d2, cur.revision, &c, None)
        })
        .await;
    let offtray_storage::repos::drafts::DraftUpdate::Updated(updated) = updated else {
        panic!("not updated");
    };
    assert!(!updated.sync_conflict);
}

#[tokio::test]
async fn discards_queue_each_provider_key_once_and_remember_the_token() {
    let (t, a, d) = setup().await;
    let d2 = d.clone();
    t.w(move |tx| {
        assert!(
            tx.drafts()
                .begin_push(&d2, 1, "tok", 1, "<tok.1@example.com>")?
        );
        tx.drafts().finish_push(&d2, 1, "K1")?;
        tx.drafts().link_copy(&d2, "M1", None)
    })
    .await;
    let (d2, a2) = (d.clone(), a.clone());
    t.w(move |tx| {
        tx.drafts().enqueue_provider_delete(&a2, "K1", None, None)?;
        assert!(tx.drafts().discard(&d2, None)?);
        Ok(())
    })
    .await;
    let a2 = a.clone();
    let due = t
        .r(move |rx| rx.drafts().due_provider_deletes(&a2, at(T0 + 1), 10))
        .await;
    let mut keys: Vec<_> = due.iter().map(|x| x.provider_key.clone()).collect();
    keys.sort();
    assert_eq!(keys, vec!["K1".to_owned(), "M1".to_owned()]);
    let a2 = a.clone();
    let marks = t.r(move |rx| rx.drafts().provider_delete_marks(&a2)).await;
    assert!(marks.tokens.contains("tok"));
    assert!(marks.message_ids.contains("<tok.1@example.com>"));
    // Finished rows are kept, then pruned; pending rows never are.
    let first = due[0].id;
    t.w(move |tx| tx.drafts().finish_provider_delete(first, true))
        .await;
    let n = t
        .w(|tx| tx.drafts().prune_provider_deletes(at(T0 + 1)))
        .await;
    assert_eq!(n, 2, "the finished delete and the token mark");
    let a2 = a.clone();
    assert_eq!(
        t.r(move |rx| rx.drafts().due_provider_deletes(&a2, at(T0 + 1), 10))
            .await
            .len(),
        1
    );
    // Removing the account removes its queue.
    let a2 = a.clone();
    assert!(t.w(move |tx| tx.accounts().delete(&a2)).await);
    let raw = t.raw();
    assert_eq!(
        common::count(&raw, "SELECT count(*) FROM draft_provider_deletes"),
        0
    );
}

#[tokio::test]
async fn a_provider_copy_of_a_local_draft_is_counted_once() {
    let (t, a, d) = setup().await;
    let a2 = a.clone();
    t.w(move |tx| {
        tx.messages().upsert(
            &a2,
            &msg("M1")
                .mailboxes(&["DRAFTS"])
                .message_id("<tok.1@example.com>")
                .subject("Synthetic")
                .build(),
            &UpsertOptions::default(),
        )?;
        Ok(())
    })
    .await;
    let counts = t.r(|rx| rx.conversations().counts()).await;
    // Not yet tied to the local draft: two drafts.
    assert_eq!(counts.totals[&ViewId::Drafts], 2);
    let d2 = d.clone();
    t.w(move |tx| {
        assert!(
            tx.drafts()
                .begin_push(&d2, 1, "tok", 1, "<tok.1@example.com>")?
        );
        tx.drafts().finish_push(&d2, 1, "M1")?;
        tx.drafts().link_copy(&d2, "M1", None)
    })
    .await;
    let counts = t.r(|rx| rx.conversations().counts()).await;
    assert_eq!(counts.totals[&ViewId::Drafts], 1);
}
