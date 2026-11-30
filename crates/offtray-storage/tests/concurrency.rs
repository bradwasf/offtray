//! The async boundary: a long write never blocks the Tokio runtime or the
//! readers; writers serialize; dropped futures still finish atomically; a
//! panicking closure rolls back and leaves the store usable.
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

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::{labels_account, msg, open_test_store};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::search::SearchFilter;
use offtray_storage::StorageError;
use offtray_storage::repos::messages::{BodyInput, UpsertOptions};

/// Runs on a current-thread runtime: if any SQLite work ran on the runtime
/// thread, the ticker would stall for the duration of the write.
#[tokio::test(flavor = "current_thread")]
async fn readers_and_the_runtime_keep_going_during_a_long_write() {
    let t = open_test_store().await;
    let a = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            for i in 0..1500 {
                let r = tx.messages().upsert(
                    &a,
                    &msg(&format!("seed{i}")).build(),
                    &UpsertOptions::default(),
                )?;
                tx.messages().put_body(
                    &r.message_id,
                    &BodyInput {
                        text: Some(format!("seed body word{i}")),
                        ..BodyInput::default()
                    },
                    None,
                )?;
            }
            Ok(a)
        })
        .await;

    let write_ms = Arc::new(AtomicU64::new(0));
    let w = Arc::clone(&write_ms);
    let store = t.store.clone();
    let a2 = a.clone();
    let started = Instant::now();
    // The long write: real inserts plus a hold, ~700 ms with the write lock held.
    let writer = tokio::spawn(async move {
        store
            .transaction(move |tx| {
                for i in 0..1000 {
                    tx.messages().upsert(
                        &a2,
                        &msg(&format!("long{i}")).build(),
                        &UpsertOptions::default(),
                    )?;
                }
                std::thread::sleep(Duration::from_millis(400));
                Ok::<_, StorageError>(())
            })
            .await
            .unwrap();
        w.store(
            u64::try_from(started.elapsed().as_millis()).unwrap(),
            Ordering::SeqCst,
        );
    });
    // A second writer queues behind it (async wait, not a blocked thread).
    let store = t.store.clone();
    let a3 = a.clone();
    let second = tokio::spawn(async move {
        let t0 = Instant::now();
        store
            .transaction(move |tx| {
                tx.messages()
                    .upsert(&a3, &msg("second").build(), &UpsertOptions::default())
                    .map(|_| ())
            })
            .await
            .unwrap();
        t0.elapsed()
    });

    // Ticker: how late does a 5 ms timer fire while the write runs?
    let ticker = tokio::spawn(async move {
        let mut worst = Duration::ZERO;
        let mut ticks = 0u32;
        let begin = Instant::now();
        while begin.elapsed() < Duration::from_millis(600) {
            let before = Instant::now();
            tokio::time::sleep(Duration::from_millis(5)).await;
            worst = worst.max(before.elapsed().saturating_sub(Duration::from_millis(5)));
            ticks += 1;
        }
        (worst, ticks)
    });

    // Readers: lists, counts and searches complete while the write holds its lock.
    let mut reads_during_write = 0u32;
    let mut read_latencies = Vec::new();
    let begin = Instant::now();
    while begin.elapsed() < Duration::from_millis(500) {
        let r0 = Instant::now();
        let page = t
            .store
            .list_conversations(ConversationListQuery {
                view: Some(ViewId::Inbox),
                ..ConversationListQuery::default()
            })
            .await
            .unwrap();
        assert_eq!(page.items.len(), 50);
        t.store.view_counts().await.unwrap();
        let hits = t
            .store
            .read(|rx| {
                rx.search().search(
                    &SearchFilter {
                        text: vec!["word7".into()],
                        ..SearchFilter::default()
                    },
                    None,
                    None,
                    10,
                )
            })
            .await
            .unwrap();
        assert_eq!(hits.items.len(), 1);
        read_latencies.push(r0.elapsed());
        if write_ms.load(Ordering::SeqCst) == 0 {
            reads_during_write += 1;
        }
    }
    let (worst_tick, ticks) = ticker.await.unwrap();
    writer.await.unwrap();
    let second_wait = second.await.unwrap();
    let total_write = write_ms.load(Ordering::SeqCst);
    read_latencies.sort();
    let p50 = read_latencies[read_latencies.len() / 2];
    let max = *read_latencies.last().unwrap();
    eprintln!(
        "long write {total_write} ms; {reads_during_write} read rounds completed during it (p50 {p50:?}, max {max:?}); \
         {ticks} timer ticks, worst lateness {worst_tick:?}; queued writer waited {second_wait:?}"
    );
    assert!(total_write >= 400);
    assert!(
        reads_during_write >= 3,
        "readers must not wait for the writer"
    );
    assert!(
        worst_tick < Duration::from_millis(50),
        "runtime stalled for {worst_tick:?}"
    );
    assert!(
        second_wait >= Duration::from_millis(300),
        "writers serialize"
    );
    // Everything committed.
    let a4 = a.clone();
    let n = t
        .r(move |rx| Ok(rx.sync().state(&a4)?.coverage.message_count))
        .await;
    assert_eq!(n, 1500 + 1000 + 1);
}

#[tokio::test]
async fn a_dropped_future_still_commits_atomically() {
    let t = open_test_store().await;
    let a = t.w(|tx| Ok(labels_account(tx, "a"))).await;
    let a2 = a.clone();
    let fut = t.store.transaction(move |tx| {
        std::thread::sleep(Duration::from_millis(100));
        tx.messages()
            .upsert(&a2, &msg("late").build(), &UpsertOptions::default())
            .map(|_| ())
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(5), fut)
            .await
            .is_err()
    );
    // The next write queues behind the abandoned one, which completed as a unit.
    let a2 = a.clone();
    let present = t
        .w(move |tx| Ok(tx.messages().id_by_key(&a2, "late")?.is_some()))
        .await;
    assert!(present);
}

#[tokio::test]
async fn a_panicking_closure_rolls_back_and_the_store_stays_usable() {
    let t = open_test_store().await;
    let a = t.w(|tx| Ok(labels_account(tx, "a"))).await;
    let a2 = a.clone();
    let r: Result<(), StorageError> = t
        .store
        .transaction(move |tx| {
            tx.messages()
                .upsert(&a2, &msg("doomed").build(), &UpsertOptions::default())?;
            panic!("bug in a caller's closure");
        })
        .await;
    assert!(matches!(r, Err(StorageError::Task)));
    let a2 = a.clone();
    let r: Result<(), StorageError> = t.store.read(move |_rx| panic!("reader bug {a2:?}")).await;
    assert!(matches!(r, Err(StorageError::Task)));
    let a2 = a.clone();
    let (gone, ok) = t
        .w(move |tx| {
            let gone = tx.messages().id_by_key(&a2, "doomed")?.is_none();
            tx.messages()
                .upsert(&a2, &msg("fine").build(), &UpsertOptions::default())?;
            Ok((gone, true))
        })
        .await;
    assert!(gone && ok);
    assert_eq!(
        t.store.view_counts().await.unwrap().unified[&ViewId::Inbox],
        1
    );
}

#[tokio::test]
async fn closed_stores_refuse_work() {
    let t = open_test_store().await;
    t.store.close().await.unwrap();
    assert!(matches!(
        t.store.view_counts().await,
        Err(StorageError::Closed)
    ));
    assert!(matches!(
        t.store.transaction(|tx| tx.preferences().get()).await,
        Err(StorageError::Closed)
    ));
}
