//! Keyset pagination: stable under concurrent inserts and removals, ordered
//! by (last message time, id) newest first, tamper-evident cursors.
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

use std::collections::{HashMap, HashSet};

use common::{labels_account, msg, open_test_store};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::ids::{ConversationId, Cursor};
use offtray_storage::StorageError;
use offtray_storage::repos::messages::UpsertOptions;

const BASE: i64 = 1_767_225_600_000; // 2026-01-01

fn inbox(limit: u32, cursor: Option<Cursor>) -> ConversationListQuery {
    ConversationListQuery {
        view: Some(ViewId::Inbox),
        limit,
        cursor,
        ..ConversationListQuery::default()
    }
}

#[tokio::test]
async fn is_stable_while_rows_are_inserted_and_removed_between_pages() {
    let t = open_test_store().await;
    let (a, key_to_conv) = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            let mut map = HashMap::new();
            for i in 0..150i64 {
                // Groups of three share a timestamp to exercise the id tie-break.
                let key = format!("p{i}");
                let r = tx.messages().upsert(
                    &a,
                    &msg(&key).received(BASE + (i / 3) * 1000).build(),
                    &UpsertOptions::default(),
                )?;
                map.insert(key, r.conversation_id);
            }
            Ok((a, map))
        })
        .await;
    let pre_existing: HashSet<ConversationId> = key_to_conv.values().cloned().collect();
    let mut removed: HashSet<ConversationId> = HashSet::new();
    let mut seen: Vec<ConversationId> = Vec::new();
    let mut cursor = None;
    let mut page = 0i64;
    loop {
        let res = t
            .store
            .list_conversations(inbox(20, cursor.clone()))
            .await
            .unwrap();
        seen.extend(res.items.iter().map(|i| i.id.clone()));
        cursor = res.next_cursor;
        page += 1;
        // Mutate between pages: newer mail on top, older mail below, removals on both sides.
        let (a2, p) = (a.clone(), page);
        let victims = [
            format!("p{}", (140 - p * 7).max(0)),
            format!("p{}", 149 - p),
        ];
        let v2 = victims.clone();
        let gone = t
            .w(move |tx| {
                tx.messages().upsert(
                    &a2,
                    &msg(&format!("new-top-{p}"))
                        .received(BASE + 10_000_000 + p)
                        .build(),
                    &UpsertOptions::default(),
                )?;
                tx.messages().upsert(
                    &a2,
                    &msg(&format!("new-old-{p}"))
                        .received(BASE - 1000 * p)
                        .build(),
                    &UpsertOptions::default(),
                )?;
                let mut gone = Vec::new();
                for k in &v2 {
                    if tx.messages().remove(&a2, k)? {
                        gone.push(k.clone());
                    }
                }
                Ok(gone)
            })
            .await;
        for k in gone {
            removed.insert(key_to_conv[&k].clone());
        }
        if cursor.is_none() || page >= 50 {
            break;
        }
    }
    assert_eq!(
        seen.iter().collect::<HashSet<_>>().len(),
        seen.len(),
        "no duplicates"
    );
    for id in &pre_existing {
        if removed.contains(id) && !seen.contains(id) {
            continue; // removed before the walk reached it
        }
        assert!(seen.contains(id), "no skips of pre-existing rows");
    }
    // Rows inserted above the cursor never appear on later pages.
    let top: Vec<ConversationId> = seen
        .iter()
        .filter(|id| !pre_existing.contains(*id))
        .cloned()
        .collect();
    let tops = t
        .r(move |rx| {
            let mut out = Vec::new();
            for id in &top {
                if let Some(c) = rx.conversations().get(id, None)? {
                    out.push(c.last_message_at.as_millis());
                }
            }
            Ok(out)
        })
        .await;
    assert!(tops.iter().all(|t| *t < BASE + 10_000_000));
}

#[tokio::test]
async fn orders_by_last_message_time_then_id_newest_first() {
    let t = open_test_store().await;
    t.w(|tx| {
        let a = labels_account(tx, "a");
        for i in 0..30i64 {
            tx.messages().upsert(
                &a,
                &msg(&format!("o{i}"))
                    .received(BASE + (i % 5) * 1000)
                    .build(),
                &UpsertOptions::default(),
            )?;
        }
        Ok(())
    })
    .await;
    let mut all: Vec<(i64, String)> = Vec::new();
    let mut cursor = None;
    loop {
        let res = t.store.list_conversations(inbox(7, cursor)).await.unwrap();
        all.extend(
            res.items
                .iter()
                .map(|i| (i.last_message_at.as_millis(), i.id.to_string())),
        );
        cursor = res.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(all.len(), 30);
    let mut sorted = all.clone();
    sorted.sort_by(|x, y| y.cmp(x));
    assert_eq!(all, sorted);
    // Limits are clamped to 1..=200.
    let one = t.store.list_conversations(inbox(0, None)).await.unwrap();
    assert_eq!(one.items.len(), 1);
}

#[tokio::test]
async fn rejects_malformed_cursors() {
    let t = open_test_store().await;
    for c in [
        "%%%",
        "abc",
        "1.x.ABC",
        "2.5.ABC",
        "1.5.",
        "1.5.a/b",
        "1.99999999999999999999.A",
        "1.5.A.B",
    ] {
        let r = t
            .store
            .list_conversations(inbox(10, Some(Cursor::new(c).unwrap())))
            .await;
        assert!(matches!(r, Err(StorageError::InvalidCursor)), "{c}: {r:?}");
    }
}
