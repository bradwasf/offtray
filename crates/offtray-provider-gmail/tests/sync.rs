//! Pull-based sync against the fake: initial listing, history records,
//! expiry, pagination, label and flag mapping, `fetch_raw`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::BTreeSet;
use std::time::Duration;

use offtray_contracts::ErrorCategory;
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{
    CancellationToken, ProviderAdapter, ProviderMessageFlags, SyncChange, SyncRequest,
};
use offtray_testkit::conformance::Mirror;
use offtray_testkit_gmail::{Fault, FaultAction, FaultMatch, Route};

const BASE: i64 = 1_767_225_600_000; // 2026-01-01T00:00:00Z

fn ids_of(batches: &[offtray_contracts::provider::SyncBatch]) -> Vec<String> {
    batches
        .iter()
        .flat_map(|b| &b.changes)
        .filter_map(|c| match c {
            SyncChange::MessageUpsert { message } => Some(message.key.clone()),
            _ => None,
        })
        .collect()
}

fn mirror(batches: &[offtray_contracts::provider::SyncBatch]) -> Mirror {
    let mut m = Mirror::new();
    for b in batches {
        m.apply_batch(b);
    }
    m
}

#[tokio::test]
async fn initial_sync_is_newest_first_metadata_only_and_resumable_from_every_cursor() {
    let fake = common::fake().await;
    let mut ids = Vec::new();
    for i in 0..30 {
        let labels: &[&str] = match i % 5 {
            0 => &["INBOX", "UNREAD"],
            1 => &["INBOX"],
            2 => &[],
            3 => &["SPAM"],
            _ => &["TRASH"],
        };
        ids.push(common::deliver(
            &fake,
            &format!("m{i}"),
            labels,
            BASE + i * 60_000,
        ));
    }
    let a = common::connected(&fake).await;
    fake.clear_requests();
    for batch_size in [1usize, 3, 7] {
        let full = common::pull_all(&*a.adapter, None, batch_size).await;
        for b in &full {
            assert!(b.changes.len() <= batch_size);
        }
        let got = ids_of(&full);
        // Newest first, every message (spam and trash included) exactly once.
        let mut expected = ids.clone();
        expected.reverse();
        assert_eq!(got, expected, "batch size {batch_size}");
        for i in 0..full.len() - 1 {
            let resumed =
                common::pull_all(&*a.adapter, Some(full[i].cursor.clone()), batch_size).await;
            let mut all = ids_of(&full[..=i]);
            all.extend(ids_of(&resumed));
            let unique: BTreeSet<&String> = all.iter().collect();
            assert_eq!(unique.len(), 30);
            assert_eq!(
                all.len(),
                30,
                "resume after batch {i} (size {batch_size}) repeated work"
            );
        }
    }
    let log = fake.requests();
    assert!(
        log.iter()
            .filter(|r| r.route == Route::MessagesGet)
            .all(|r| r.param("format").as_deref() == Some("metadata"))
    );
    assert!(
        log.iter()
            .filter(|r| r.route == Route::MessagesList)
            .all(|r| r.param("includeSpamTrash").as_deref() == Some("true"))
    );
    assert!(
        !log.iter()
            .any(|r| matches!(r.route, Route::MessagesModify | Route::MessagesBatchModify))
    );
    common::assert_no_delete(&fake);
}

#[tokio::test]
async fn baseline_is_recorded_before_listing_and_mid_sync_mail_is_reported_once() {
    let fake = common::fake().await;
    for i in 0..10 {
        common::deliver(&fake, &format!("m{i}"), &["INBOX"], BASE + i * 1000);
    }
    let a = common::connected(&fake).await;
    fake.clear_requests();
    let first = common::pull(&*a.adapter, None, 12).await.unwrap();
    let log = fake.requests();
    let profile = log.iter().position(|r| r.route == Route::Profile).unwrap();
    let list = log
        .iter()
        .position(|r| r.route == Route::MessagesList)
        .unwrap();
    assert!(
        profile < list,
        "the baseline must be recorded before listing"
    );
    // New mail and a label change on an already-listed message arrive now.
    let late = common::deliver(&fake, "late", &["INBOX", "UNREAD"], BASE + 99_000);
    let listed = ids_of(std::slice::from_ref(&first));
    fake.set_labels(&listed[0], &["STARRED"], &[]).unwrap();
    let rest = common::pull_all(&*a.adapter, Some(first.cursor.clone()), 12).await;
    let mut all = vec![first];
    all.extend(rest);
    let m = mirror(&all);
    assert_eq!(m.messages.len(), 11);
    assert_eq!(
        m.messages[&late].flags,
        ProviderMessageFlags {
            seen: false,
            ..ProviderMessageFlags::default()
        }
    );
    assert!(m.messages[&listed[0]].flags.flagged);
    // Caught up: an idle pull is empty.
    let idle = common::pull(&*a.adapter, m.cursor.clone(), 12)
        .await
        .unwrap();
    assert!(idle.changes.is_empty() && !idle.more);
    assert!(idle.progress.is_none());
}

#[tokio::test]
async fn since_limits_the_initial_sync() {
    let fake = common::fake().await;
    for i in 0..10 {
        common::deliver(
            &fake,
            &format!("m{i}"),
            &["INBOX"],
            BASE + i * 3_600_000 + 500,
        );
    }
    let a = common::connected(&fake).await;
    let since = offtray_contracts::Instant::from_millis(BASE + 5 * 3_600_000 + 500).unwrap();
    let mut cursor = None;
    let mut got = Vec::new();
    loop {
        let b = a
            .adapter
            .sync(
                SyncRequest {
                    cursor: cursor.clone(),
                    since: Some(since),
                    batch_size: 50,
                },
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        got.extend(ids_of(std::slice::from_ref(&b)));
        cursor = Some(b.cursor);
        if !b.more {
            break;
        }
    }
    assert_eq!(got.len(), 5);
    let q = fake
        .requests()
        .into_iter()
        .find(|r| r.route == Route::MessagesList)
        .and_then(|r| r.param("q"))
        .unwrap();
    assert!(q.starts_with("after:"), "{q}");
}

#[tokio::test]
async fn each_history_record_type_is_mapped() {
    let fake = common::fake().await;
    let work = fake.create_label("Work");
    let keep = common::deliver(&fake, "keep", &["INBOX", "UNREAD"], BASE);
    let gone = common::deliver(&fake, "gone", &["INBOX"], BASE + 1);
    let a = common::connected(&fake).await;
    let initial = common::pull_all(&*a.adapter, None, 50).await;
    let cursor = initial.last().unwrap().cursor.clone();

    // labelAdded (user label + STARRED), labelRemoved (INBOX + UNREAD).
    fake.set_labels(&keep, &[&work, "STARRED"], &["INBOX", "UNREAD"])
        .unwrap();
    // messageDeleted.
    fake.delete_message(&gone);
    // messageAdded.
    let added = common::deliver(&fake, "added", &["INBOX", "UNREAD"], BASE + 2);

    let batches = common::pull_all(&*a.adapter, Some(cursor), 50).await;
    let changes: Vec<&SyncChange> = batches.iter().flat_map(|b| &b.changes).collect();
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, SyncChange::MessageRemove { key } if *key == gone))
    );
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, SyncChange::MessageUpsert { message } if message.key == added))
    );
    let delta = changes
        .iter()
        .find_map(|c| match c {
            SyncChange::MessageMailboxes { key, add, remove } if *key == keep => {
                Some((add.clone(), remove.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!(delta.0, vec![work.clone()]);
    assert_eq!(delta.1, vec!["INBOX".to_owned()]);
    let flags = changes
        .iter()
        .find_map(|c| match c {
            SyncChange::MessageFlags { key, flags } if *key == keep => Some(*flags),
            _ => None,
        })
        .unwrap();
    assert!(flags.seen && flags.flagged && !flags.draft);
    // De-duplicated: one delta and one flag change for `keep`, though the
    // fake recorded two records for it.
    let for_keep = changes.iter().filter(|c| match c {
        SyncChange::MessageMailboxes { key, .. } | SyncChange::MessageFlags { key, .. } => {
            *key == keep
        }
        _ => false,
    });
    assert_eq!(for_keep.count(), 2);
    // Applied to a mirror, the state equals a fresh full sync.
    let mut all = initial.clone();
    all.extend(batches);
    let incremental = mirror(&all);
    let fresh = mirror(&common::pull_all(&*a.adapter, None, 50).await);
    assert_eq!(incremental.messages, fresh.messages);
}

#[tokio::test]
async fn flag_only_changes_and_tight_budgets() {
    let fake = common::fake().await;
    let work = fake.create_label("Work");
    let m = common::deliver(&fake, "m", &["INBOX", "UNREAD"], BASE);
    let a = common::connected(&fake).await;
    let cursor = common::pull_all(&*a.adapter, None, 50)
        .await
        .last()
        .unwrap()
        .cursor
        .clone();

    fake.set_labels(&m, &[], &["UNREAD"]).unwrap();
    let b = common::pull_all(&*a.adapter, Some(cursor.clone()), 50).await;
    let changes: Vec<&SyncChange> = b.iter().flat_map(|b| &b.changes).collect();
    assert_eq!(changes.len(), 1);
    assert!(matches!(changes[0], SyncChange::MessageFlags { flags, .. } if flags.seen));
    let cursor = b.last().unwrap().cursor.clone();

    // A label and a flag change with room for one change: one upsert.
    fake.set_labels(&m, &[&work, "STARRED"], &[]).unwrap();
    let b = common::pull(&*a.adapter, Some(cursor), 1).await.unwrap();
    assert_eq!(b.changes.len(), 1);
    match &b.changes[0] {
        SyncChange::MessageUpsert { message } => {
            assert!(message.flags.flagged && message.mailbox_keys.contains(&work));
        }
        other => panic!("expected an upsert, got {other:?}"),
    }
}

#[tokio::test]
async fn vanished_messages_and_hidden_labels() {
    let fake = common::fake().await;
    let m = common::deliver(&fake, "m", &["INBOX", "CHAT", "CATEGORY_SOCIAL"], BASE);
    let a = common::connected(&fake).await;
    let initial = common::pull_all(&*a.adapter, None, 50).await;
    let mir = mirror(&initial);
    let msg = &mir.messages[&m];
    assert_eq!(
        msg.mailbox_keys,
        vec!["CATEGORY_SOCIAL".to_owned(), "INBOX".to_owned()]
    );
    assert!(!mir.mailboxes.contains_key("CHAT"));
    assert!(!mir.mailboxes.contains_key("UNREAD") && !mir.mailboxes.contains_key("STARRED"));
    assert_eq!(mir.mailboxes["CATEGORY_SOCIAL"].name, "Social");
    assert!(mir.role_key(MailboxRole::Archive).is_none());
    assert_eq!(mir.role_key(MailboxRole::Junk).as_deref(), Some("SPAM"));
    // A hidden-label-only change produces nothing.
    let cursor = initial.last().unwrap().cursor.clone();
    fake.set_labels(&m, &[], &["CHAT"]).unwrap();
    let b = common::pull_all(&*a.adapter, Some(cursor), 50).await;
    assert_eq!(b.iter().map(|b| b.changes.len()).sum::<usize>(), 0);
    let cursor = b.last().unwrap().cursor.clone();
    // A label change whose message disappeared without a history record.
    fake.set_labels(&m, &["STARRED"], &[]).unwrap();
    fake.mailbox(|mb| mb.messages.remove(&m));
    let b = common::pull_all(&*a.adapter, Some(cursor), 50).await;
    let changes: Vec<&SyncChange> = b.iter().flat_map(|b| &b.changes).collect();
    assert_eq!(changes.len(), 1);
    assert!(matches!(changes[0], SyncChange::MessageRemove { key } if *key == m));
}

#[tokio::test]
async fn label_and_flag_mapping_matrix() {
    let fake = common::fake().await;
    let parent = fake.create_label("Projects");
    let child = fake.create_label("Projects/Alpha");
    let cases: Vec<(&[&str], ProviderMessageFlags, Vec<&str>)> = vec![
        (
            &["INBOX", "UNREAD"],
            ProviderMessageFlags {
                seen: false,
                ..Default::default()
            },
            vec!["INBOX"],
        ),
        (
            &["INBOX", "STARRED"],
            ProviderMessageFlags {
                seen: true,
                flagged: true,
                ..Default::default()
            },
            vec!["INBOX"],
        ),
        (
            &["DRAFT"],
            ProviderMessageFlags {
                seen: true,
                draft: true,
                ..Default::default()
            },
            vec!["DRAFT"],
        ),
        (
            &["SENT", "IMPORTANT"],
            ProviderMessageFlags {
                seen: true,
                ..Default::default()
            },
            vec!["IMPORTANT", "SENT"],
        ),
        (
            &["TRASH", "UNREAD", "STARRED"],
            ProviderMessageFlags {
                seen: false,
                flagged: true,
                ..Default::default()
            },
            vec!["TRASH"],
        ),
        (
            &[],
            ProviderMessageFlags {
                seen: true,
                ..Default::default()
            },
            vec![],
        ),
    ];
    let mut ids = Vec::new();
    for (i, (labels, _, _)) in cases.iter().enumerate() {
        ids.push(common::deliver(
            &fake,
            &format!("x{i}"),
            labels,
            BASE + i64::try_from(i).unwrap(),
        ));
    }
    let both = common::deliver(&fake, "labelled", &["INBOX"], BASE + 100);
    fake.set_labels(&both, &[&child, &parent], &[]).unwrap();
    let a = common::connected(&fake).await;
    let m = mirror(&common::pull_all(&*a.adapter, None, 50).await);
    for ((_, flags, keys), id) in cases.iter().zip(&ids) {
        let msg = &m.messages[id];
        assert_eq!(msg.flags, *flags, "{id}");
        assert_eq!(msg.mailbox_keys, *keys, "{id}");
        assert!(msg.thread_key.is_some());
    }
    assert_eq!(
        m.mailboxes[&child].parent_key.as_deref(),
        Some(parent.as_str())
    );
    assert_eq!(m.mailboxes[&child].path, vec!["Projects", "Alpha"]);
    assert_eq!(m.mailboxes[&child].name, "Alpha");
    assert_eq!(m.messages[&both].mailbox_keys.len(), 3);
}

#[tokio::test]
async fn label_create_rename_delete_are_announced() {
    let fake = common::fake().await;
    let old = fake.create_label("Old");
    let m = common::deliver(&fake, "m", &["INBOX"], BASE);
    fake.set_labels(&m, &[&old], &[]).unwrap();
    let a = common::connected(&fake).await;
    let mut all = common::pull_all(&*a.adapter, None, 50).await;
    let new = fake.create_label("New");
    fake.rename_label(&old, "Renamed");
    let b = common::pull_all(&*a.adapter, all.last().map(|b| b.cursor.clone()), 50).await;
    let changes: Vec<&SyncChange> = b.iter().flat_map(|b| &b.changes).collect();
    assert!(
        changes
            .iter()
            .any(|c| matches!(c, SyncChange::MailboxUpsert { mailbox } if mailbox.key == new))
    );
    assert!(changes.iter().any(|c| matches!(c, SyncChange::MailboxUpsert { mailbox } if mailbox.key == old && mailbox.name == "Renamed")));
    all.extend(b);
    fake.delete_label(&old);
    let b = common::pull_all(&*a.adapter, all.last().map(|b| b.cursor.clone()), 50).await;
    assert!(
        b.iter()
            .flat_map(|b| &b.changes)
            .any(|c| matches!(c, SyncChange::MailboxRemove { mailbox_key } if *mailbox_key == old))
    );
    all.extend(b);
    let mir = mirror(&all);
    assert!(!mir.messages[&m].mailbox_keys.contains(&old));
}

#[tokio::test]
async fn a_label_created_during_a_call_is_announced_before_its_messages() {
    let fake = common::fake().await;
    let m = common::deliver(&fake, "m", &["INBOX"], BASE);
    let a = common::connected(&fake).await;
    let cursor = common::pull_all(&*a.adapter, None, 50)
        .await
        .last()
        .unwrap()
        .cursor
        .clone();
    // Slow down metadata so a label appears after the listing of labels.
    fake.inject(
        Fault::new(
            FaultMatch::get_format("metadata"),
            FaultAction::Delay(Duration::from_millis(800)),
        )
        .once(),
    );
    fake.set_labels(&m, &["STARRED"], &[]).unwrap();
    let adapter = std::sync::Arc::clone(&a.adapter);
    let c = cursor.clone();
    let pending = tokio::spawn(async move { common::pull(&*adapter, Some(c), 50).await });
    tokio::time::sleep(Duration::from_millis(250)).await;
    let late = fake.create_label("Late");
    fake.mailbox(|mb| {
        mb.messages
            .get_mut(&m)
            .map(|x| x.labels.insert(late.clone()))
    });
    let first = pending.await.unwrap().unwrap();
    assert!(first.more);
    assert!(
        first
            .changes
            .iter()
            .all(|c| matches!(c, SyncChange::MailboxUpsert { .. }))
    );
    assert!(
        first
            .changes
            .iter()
            .any(|c| matches!(c, SyncChange::MailboxUpsert { mailbox } if mailbox.key == late))
    );
    let rest = common::pull_all(&*a.adapter, Some(first.cursor.clone()), 50).await;
    let flags = rest.iter().flat_map(|b| &b.changes).find_map(|c| match c {
        SyncChange::MessageFlags { key, flags } if *key == m => Some(*flags),
        SyncChange::MessageUpsert { message } if message.key == m => Some(message.flags),
        _ => None,
    });
    assert!(flags.is_some_and(|f| f.flagged));
}

#[tokio::test]
async fn long_history_is_paged_and_resumable() {
    let fake = common::fake().await;
    let mut ids = Vec::new();
    for i in 0..40 {
        ids.push(common::deliver(
            &fake,
            &format!("m{i}"),
            &["INBOX", "UNREAD"],
            BASE + i,
        ));
    }
    let a = common::connected(&fake).await;
    let before = common::pull_all(&*a.adapter, None, 100).await;
    let cursor = before.last().unwrap().cursor.clone();
    // 40 x 2 x 4 = 320 records: several history pages of 100.
    for round in 0..4 {
        for id in &ids {
            if round % 2 == 0 {
                fake.set_labels(id, &["STARRED"], &["UNREAD"]).unwrap();
            } else {
                fake.set_labels(id, &["UNREAD"], &["STARRED"]).unwrap();
            }
        }
    }
    for id in ids.iter().take(5) {
        fake.set_labels(id, &["STARRED"], &["UNREAD", "INBOX"])
            .unwrap();
    }
    fake.clear_requests();
    let batches = common::pull_all(&*a.adapter, Some(cursor), 7).await;
    for b in &batches {
        assert!(b.changes.len() <= 7);
    }
    let expected = mirror(&common::pull_all(&*a.adapter, None, 100).await).messages;
    // State at the cursor + every history batch = the final state.
    let mut replay = mirror(&before);
    for b in &batches {
        replay.apply_batch(b);
    }
    assert_eq!(replay.messages, expected);
    // Resuming from any intermediate cursor reaches the same state.
    for i in 0..batches.len() - 1 {
        let mut m = mirror(&before);
        for b in &batches[..=i] {
            m.apply_batch(b);
        }
        for b in &common::pull_all(&*a.adapter, Some(batches[i].cursor.clone()), 7).await {
            m.apply_batch(b);
        }
        assert_eq!(m.messages, expected, "resume after batch {i}");
    }
    assert!(
        fake.requests()
            .iter()
            .filter(|r| r.route == Route::HistoryList)
            .count()
            > 3
    );
}

#[tokio::test]
async fn expired_history_is_invalid_cursor() {
    let fake = common::fake().await;
    common::deliver(&fake, "m", &["INBOX"], BASE);
    let a = common::connected(&fake).await;
    let cursor = common::pull_all(&*a.adapter, None, 50)
        .await
        .last()
        .unwrap()
        .cursor
        .clone();
    fake.expire_history();
    let e = common::pull(&*a.adapter, Some(cursor), 50)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::InvalidCursor);
    assert!(!e.is_cancelled());
    // Recovery: a fresh initial sync works.
    assert_eq!(
        ids_of(&common::pull_all(&*a.adapter, None, 50).await).len(),
        1
    );
}

#[tokio::test]
async fn fetch_raw_returns_exact_bytes_without_changing_labels() {
    let fake = common::fake().await;
    let raw = common::raw_message("raw", "Raw test", "");
    let id = fake.deliver(
        raw.clone(),
        &offtray_testkit_gmail::DeliverOptions::default(),
    );
    let a = common::connected(&fake).await;
    let got = a
        .adapter
        .fetch_raw(&id, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(got, raw);
    assert!(fake.message(&id).unwrap().labels.contains("UNREAD"));
    assert!(
        fake.requests()
            .iter()
            .any(|r| r.route == Route::MessagesGet && r.param("format").as_deref() == Some("raw"))
    );
    assert!(
        !fake
            .requests()
            .iter()
            .any(|r| r.route == Route::MessagesModify)
    );
    // Unknown and malformed keys.
    for key in ["0000000000000000", "../../profile", "a b", ""] {
        let e = a
            .adapter
            .fetch_raw(key, &CancellationToken::new())
            .await
            .unwrap_err();
        assert_eq!(e.category, ErrorCategory::NotFound, "{key:?}");
    }
    assert!(
        !fake
            .requests()
            .iter()
            .any(|r| r.path.contains("..") || r.path.contains(' '))
    );
}

/// Topic signals (ADR 0025) arrive with the metadata headers, bounded.
#[tokio::test]
async fn list_and_automation_headers_reach_the_message_headers() {
    let fake = common::fake().await;
    let long = format!("List-Id: <{}.lists.example.org>\r\n", "x".repeat(400));
    for (id, extra) in [
        (
            "list",
            "List-Id: Dev <dev.lists.example.org>\r\nList-Post: <mailto:dev@lists.example.org>\r\nList-Unsubscribe: <mailto:leave@lists.example.org>\r\n"
                .to_owned(),
        ),
        (
            "bulk",
            "Precedence: Bulk\r\nList-Post: NO (posting not allowed)\r\nAuto-Submitted: auto-generated\r\n"
                .to_owned(),
        ),
        ("long", long),
        ("plain", String::new()),
    ] {
        fake.deliver(
            common::raw_message(id, &format!("Subject {id}"), &extra),
            &offtray_testkit_gmail::DeliverOptions {
                labels: vec!["INBOX".to_owned()],
                internal_date: Some(BASE),
            },
        );
    }
    let a = common::connected(&fake).await;
    let batches = common::pull_all(&*a.adapter, None, 50).await;
    let headers: std::collections::HashMap<String, _> = batches
        .iter()
        .flat_map(|b| &b.changes)
        .filter_map(|c| match c {
            SyncChange::MessageUpsert { message } => Some((
                message.headers.message_id.clone().unwrap(),
                message.headers.clone(),
            )),
            _ => None,
        })
        .collect();
    let list = &headers["<list@mailbox.example>"];
    assert_eq!(list.list_id.as_deref(), Some("Dev <dev.lists.example.org>"));
    assert!(list.list_post && list.list_unsubscribe);
    let bulk = &headers["<bulk@mailbox.example>"];
    assert_eq!(bulk.precedence.as_deref(), Some("Bulk"));
    assert_eq!(bulk.auto_submitted.as_deref(), Some("auto-generated"));
    assert!(!bulk.list_post, "List-Post: NO is not a postable list");
    assert!(!bulk.list_unsubscribe);
    let long = &headers["<long@mailbox.example>"];
    assert!(long.list_id.as_ref().unwrap().len() <= offtray_contracts::provider::HEADER_SIGNAL_MAX);
    let plain = &headers["<plain@mailbox.example>"];
    assert_eq!(plain.list_id, None);
    assert!(!plain.list_post && !plain.list_unsubscribe);
    assert_eq!(
        (plain.precedence.as_ref(), plain.auto_submitted.as_ref()),
        (None, None)
    );
}
