//! Per-folder delta sync against the fake: paging within the budget, the
//! `since` filter, oversized pages, link origin checks, folder changes,
//! expiry and throttling.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::BTreeMap;

use offtray_contracts::ErrorCategory;
use offtray_contracts::Instant;
use offtray_contracts::domain::MailboxRole;
use offtray_contracts::provider::{
    CancellationToken, ProviderAdapter, SyncBatch, SyncChange, SyncRequest,
};
use offtray_testkit_graph::{Fault, FaultAction, FaultMatch, Route, iso};

const T0: i64 = 1_768_478_400_000;
const HOUR: i64 = 3_600_000;

fn upserts(batches: &[SyncBatch]) -> Vec<String> {
    batches
        .iter()
        .flat_map(|b| &b.changes)
        .filter_map(|c| match c {
            SyncChange::MessageUpsert { message } => message.headers.message_id.clone(),
            _ => None,
        })
        .collect()
}

fn mailbox_upserts(batches: &[SyncBatch]) -> Vec<(String, String, Option<MailboxRole>)> {
    batches
        .iter()
        .flat_map(|b| &b.changes)
        .filter_map(|c| match c {
            SyncChange::MailboxUpsert { mailbox } => {
                Some((mailbox.key.clone(), mailbox.path.join("/"), mailbox.role))
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn initial_sync_pages_within_the_budget_and_reports_each_message_once() {
    let fake = common::fake().await;
    for i in 0..30 {
        common::deliver(&fake, &format!("m{i}"), "inbox", T0 + i * HOUR);
    }
    for i in 0..5 {
        common::deliver(&fake, &format!("s{i}"), "sentitems", T0 + i * HOUR);
    }
    let a = common::connected(&fake).await;
    fake.clear_requests();
    let batches = common::pull_all(&*a.adapter, None, 7).await;
    for b in &batches {
        assert!(b.changes.len() <= 7);
    }
    let mut ids = upserts(&batches);
    assert_eq!(ids.len(), 35);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 35, "no duplicates");
    // Roles of the well-known folders; hidden folders are never announced.
    let mailboxes = mailbox_upserts(&batches);
    let roles: BTreeMap<String, Option<MailboxRole>> =
        mailboxes.iter().map(|(_, p, r)| (p.clone(), *r)).collect();
    assert_eq!(roles["Inbox"], Some(MailboxRole::Inbox));
    assert_eq!(roles["Archive"], Some(MailboxRole::Archive));
    assert_eq!(roles["Sent Items"], Some(MailboxRole::Sent));
    assert_eq!(roles["Drafts"], Some(MailboxRole::Drafts));
    assert_eq!(roles["Deleted Items"], Some(MailboxRole::Trash));
    assert_eq!(roles["Junk Email"], Some(MailboxRole::Junk));
    assert!(!roles.contains_key("Outbox"));
    assert!(!roles.keys().any(|k| k.starts_with("Sync Issues")));
    // Progress grows and ends with a total.
    let done: Vec<u64> = batches.iter().map(|b| b.progress.unwrap().done).collect();
    assert!(done.windows(2).all(|w| w[0] <= w[1]));
    assert_eq!(batches.last().unwrap().progress.unwrap().total, Some(35));
    // Every message request asked for a page no larger than the budget,
    // with immutable ids, and the first request of a folder selected only
    // the properties the adapter maps.
    let deltas: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| r.route == Route::MessagesDelta)
        .collect();
    assert_ne!(deltas.len(), 0);
    for r in &deltas {
        assert!(r.wants_immutable_ids());
        let size: usize = r
            .prefer
            .split(',')
            .find_map(|p| p.trim().strip_prefix("odata.maxpagesize="))
            .unwrap()
            .parse()
            .unwrap();
        assert!((1..=7).contains(&size), "{size}");
    }
    let first = deltas
        .iter()
        .find(|r| r.param("$select").is_some())
        .unwrap();
    assert!(first.param("$select").unwrap().contains("conversationId"));
    assert!(first.param("$filter").is_none(), "no since, no filter");
    // An idle incremental sync reports nothing and makes one request per
    // folder plus the listing.
    let cursor = batches.last().unwrap().cursor.clone();
    let idle = common::pull_all(&*a.adapter, Some(cursor), 50).await;
    assert_eq!(idle.len(), 1);
    assert_eq!(idle[0].changes.len(), 0);
    assert!(idle[0].progress.is_none());
    common::assert_immutable_ids(&fake);
}

#[tokio::test]
async fn since_filters_the_first_round_and_skips_older_items() {
    let fake = common::fake().await;
    for i in 0..10 {
        common::deliver(&fake, &format!("m{i}"), "inbox", T0 + i * HOUR);
    }
    let a = common::connected(&fake).await;
    fake.clear_requests();
    let since = Instant::from_millis(T0 + 5 * HOUR + 500).unwrap();
    let mut cursor = None;
    let mut batches = Vec::new();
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
        cursor = Some(b.cursor.clone());
        let more = b.more;
        batches.push(b);
        if !more {
            break;
        }
    }
    let mut ids = upserts(&batches);
    ids.sort();
    assert_eq!(
        ids,
        (6..10)
            .map(|i| format!("<m{i}@mailbox.example>"))
            .collect::<Vec<_>>()
    );
    let filter = fake
        .requests()
        .into_iter()
        .find_map(|r| r.param("$filter"))
        .unwrap();
    // Floored to whole seconds.
    assert_eq!(
        filter,
        format!("receivedDateTime ge {}", iso(T0 + 5 * HOUR))
    );
}

#[tokio::test]
async fn a_filtered_round_at_the_cap_restarts_unfiltered() {
    let fake = common::fake().await;
    for i in 0..6 {
        common::deliver(&fake, &format!("m{i}"), "inbox", T0 + i * HOUR);
    }
    let mut runtime = common::runtime(&fake);
    runtime.filtered_round_cap = 3;
    let a = common::account_with(&fake, runtime, None);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    fake.clear_requests();
    let b = a
        .adapter
        .sync(
            SyncRequest {
                cursor: None,
                since: Some(Instant::from_millis(T0 + 2 * HOUR).unwrap()),
                batch_size: 500,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let mut ids = upserts(std::slice::from_ref(&b));
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 4, "m2..m5, once each in the end");
    let inbox = fake.well_known_id("inbox").unwrap();
    let inbox_firsts: Vec<_> = fake
        .requests()
        .into_iter()
        .filter(|r| {
            r.route == Route::MessagesDelta
                && r.param("$select").is_some()
                && r.path
                    .contains(&offtray_testkit_graph::encode_segment(&inbox))
        })
        .collect();
    assert_eq!(inbox_firsts.len(), 2, "filtered, then unfiltered");
    assert!(inbox_firsts[0].param("$filter").is_some());
    assert!(inbox_firsts[1].param("$filter").is_none());
}

#[tokio::test]
async fn an_oversized_page_is_reported_across_calls_without_loss() {
    let fake = common::fake().await;
    for i in 0..9 {
        common::deliver(&fake, &format!("m{i}"), "inbox", T0 + i * HOUR);
    }
    let a = common::connected(&fake).await;
    // Graph treats odata.maxpagesize as a hint: pages of 4 whatever is asked.
    fake.set_message_page_override(Some(4));
    let mut batches = Vec::new();
    let mut cursor = None;
    loop {
        let b = common::pull(&*a.adapter, cursor.clone(), 3).await.unwrap();
        assert!(b.changes.len() <= 3);
        // Every call can also restart from the previous cursor.
        if let Some(c) = &cursor {
            let again = common::pull(&*a.adapter, Some(c.clone()), 3).await.unwrap();
            assert_eq!(
                again.changes, b.changes,
                "a cursor resumes deterministically"
            );
        }
        cursor = Some(b.cursor.clone());
        let more = b.more;
        batches.push(b);
        if !more {
            break;
        }
    }
    let mut ids = upserts(&batches);
    assert_eq!(ids.len(), 9);
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), 9, "no duplicates, nothing lost");
}

#[tokio::test]
async fn links_to_another_origin_are_never_followed() {
    let fake = common::fake().await;
    for i in 0..5 {
        common::deliver(&fake, &format!("m{i}"), "inbox", T0 + i * HOUR);
    }
    let a = common::connected(&fake).await;
    fake.set_link_origin(Some("https://graph.evil.example"));
    let mut cursor = None;
    let err = loop {
        match common::pull(&*a.adapter, cursor.clone(), 3).await {
            Ok(b) => {
                assert!(b.more, "sync finished although every link is foreign");
                cursor = Some(b.cursor);
            }
            Err(e) => break e,
        }
    };
    assert_eq!(err.category, ErrorCategory::Transient);
    assert!(
        err.diagnostic
            .as_deref()
            .is_some_and(|d| d == "folders:link" || d == "sync:link"),
        "{:?}",
        err.diagnostic
    );
    for r in fake.requests() {
        assert!(r.host.as_deref().is_none_or(|h| !h.contains("evil")));
    }
}

#[tokio::test]
async fn a_cursor_with_a_foreign_link_is_invalid_cursor() {
    use base64::Engine as _;
    let fake = common::fake().await;
    common::deliver(&fake, "m1", "inbox", T0);
    let a = common::connected(&fake).await;
    let done = common::pull_all(&*a.adapter, None, 100).await;
    let cursor = done.last().unwrap().cursor.clone();
    let body = cursor.strip_prefix("m1.").unwrap();
    let json = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(body)
        .unwrap();
    let text = String::from_utf8(json).unwrap();
    let origin = format!("http://{}", fake.addr());
    assert!(text.contains(&origin));
    let evil = text.replace(&origin, "https://graph.evil.example");
    let forged = format!(
        "m1.{}",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(evil)
    );
    let e = common::pull(&*a.adapter, Some(forged), 10)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::InvalidCursor);
}

#[tokio::test]
async fn folder_creation_rename_and_removal_are_announced() {
    let fake = common::fake().await;
    let a = common::connected(&fake).await;
    let done = common::pull_all(&*a.adapter, None, 100).await;
    let mut cursor = done.last().unwrap().cursor.clone();
    let parent = fake.create_folder("Projects");
    let child = fake.create_child_folder("2026", &parent);
    common::deliver(&fake, "p1", &child, T0);
    let b = common::pull_all(&*a.adapter, Some(cursor), 100).await;
    let announced = mailbox_upserts(&b);
    assert_eq!(
        announced,
        vec![
            (parent.clone(), "Projects".to_owned(), None),
            (child.clone(), "Projects/2026".to_owned(), None),
        ]
    );
    let key = b
        .iter()
        .flat_map(|x| &x.changes)
        .find_map(|c| match c {
            SyncChange::MessageUpsert { message } => Some(message.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(key.mailbox_keys, vec![child.clone()]);
    assert!(key.key.starts_with(&format!("{child}~")));
    cursor = b.last().unwrap().cursor.clone();
    // Renaming the parent changes the child's path too.
    fake.rename_folder(&parent, "Work");
    let b = common::pull_all(&*a.adapter, Some(cursor), 100).await;
    assert_eq!(
        mailbox_upserts(&b),
        vec![
            (parent.clone(), "Work".to_owned(), None),
            (child.clone(), "Work/2026".to_owned(), None),
        ]
    );
    cursor = b.last().unwrap().cursor.clone();
    // Removing it (and its child) is announced; nothing else is reported.
    fake.delete_folder(&parent);
    let b = common::pull_all(&*a.adapter, Some(cursor), 100).await;
    let mut removed: Vec<String> = b
        .iter()
        .flat_map(|x| &x.changes)
        .filter_map(|c| match c {
            SyncChange::MailboxRemove { mailbox_key } => Some(mailbox_key.clone()),
            _ => None,
        })
        .collect();
    removed.sort();
    let mut want = vec![parent, child];
    want.sort();
    assert_eq!(removed, want);
}

#[tokio::test]
async fn moves_by_another_client_are_a_remove_and_an_upsert() {
    let fake = common::fake().await;
    let id = common::deliver(&fake, "m1", "inbox", T0);
    let a = common::connected(&fake).await;
    let done = common::pull_all(&*a.adapter, None, 100).await;
    let cursor = done.last().unwrap().cursor.clone();
    fake.move_message(&id, "archive");
    let b = common::pull_all(&*a.adapter, Some(cursor), 100).await;
    let inbox = fake.well_known_id("inbox").unwrap();
    let archive = fake.well_known_id("archive").unwrap();
    let changes: Vec<&SyncChange> = b.iter().flat_map(|x| &x.changes).collect();
    assert!(changes.iter().any(|c| matches!(c,
        SyncChange::MessageRemove { key } if *key == format!("{inbox}~{id}"))));
    assert!(changes.iter().any(|c| matches!(c,
        SyncChange::MessageUpsert { message } if message.key == format!("{archive}~{id}"))));
}

#[tokio::test]
async fn expired_delta_state_is_invalid_cursor() {
    let fake = common::fake().await;
    common::deliver(&fake, "m1", "inbox", T0);
    let a = common::connected(&fake).await;
    let done = common::pull_all(&*a.adapter, None, 100).await;
    fake.expire_delta_tokens();
    let e = common::pull(&*a.adapter, Some(done.last().unwrap().cursor.clone()), 100)
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::InvalidCursor);
    // A full sync recovers.
    let again = common::pull_all(&*a.adapter, None, 100).await;
    assert_eq!(upserts(&again), vec!["<m1@mailbox.example>".to_owned()]);
}

#[tokio::test]
async fn throttling_mid_sync_returns_the_changes_so_far() {
    let fake = common::fake().await;
    for i in 0..3 {
        common::deliver(&fake, &format!("i{i}"), "inbox", T0 + i * HOUR);
        common::deliver(&fake, &format!("s{i}"), "sentitems", T0 + i * HOUR);
    }
    let a = common::connected(&fake).await;
    // Announce the mailboxes first.
    let first = common::pull(&*a.adapter, None, 1000).await.unwrap();
    assert_ne!(first.changes.len(), 0);
    // A fresh sync where the second delta request is throttled.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesDelta),
            FaultAction::throttled(Some("0")),
        )
        .after(1)
        .once(),
    );
    let b = common::pull(&*a.adapter, None, 1000).await.unwrap();
    assert!(b.more, "the throttled folder is still pending");
    let got = upserts(std::slice::from_ref(&b));
    assert_eq!(got.len(), 3, "the inbox round was reported: {got:?}");
    let rest = common::pull_all(&*a.adapter, Some(b.cursor), 1000).await;
    assert_eq!(upserts(&rest).len(), 3);
    // Throttling before anything was collected is an error the engine
    // retries later.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::FoldersDelta),
            FaultAction::throttled(Some("0")),
        )
        .once(),
    );
    let e = common::pull(&*a.adapter, None, 1000).await.unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
}

#[tokio::test]
async fn a_sync_call_is_bounded_in_requests() {
    let fake = common::fake().await;
    for i in 0..40 {
        fake.create_folder(&format!("Folder {i:02}"));
    }
    let a = common::connected(&fake).await;
    let batches = common::pull_all(&*a.adapter, None, 1000).await;
    assert!(batches.len() >= 2, "48 folders need more than 32 requests");
    let cursor = batches.last().unwrap().cursor.clone();
    // Idle rounds also respect the bound and end with more: false.
    fake.clear_requests();
    let idle = common::pull_all(&*a.adapter, Some(cursor), 1000).await;
    assert!(idle.iter().all(|b| b.changes.is_empty()));
    assert!(!idle.last().unwrap().more);
    let deltas = fake
        .requests()
        .iter()
        .filter(|r| r.route == Route::MessagesDelta)
        .count();
    assert!(deltas >= 40, "{deltas}");
}

/// Graph reports only `unsubscribeEnabled` (ADR 0025): it maps to
/// `list_unsubscribe`, and nothing else is invented.
#[tokio::test]
async fn unsubscribe_enabled_is_the_only_list_signal() {
    let fake = common::fake().await;
    for (id, extra) in [
        (
            "news",
            "List-Unsubscribe: <mailto:leave@news.example.org>\r\nList-Id: <news.example.org>\r\nList-Post: <mailto:post@news.example.org>\r\nPrecedence: bulk\r\n",
        ),
        ("plain", ""),
    ] {
        fake.deliver(
            common::raw_message(id, &format!("Subject {id}"), extra),
            &offtray_testkit_graph::DeliverOptions {
                folder: "inbox".to_owned(),
                received_ms: Some(T0),
                ..offtray_testkit_graph::DeliverOptions::default()
            },
        );
    }
    let a = common::connected(&fake).await;
    let batches = common::pull_all(&*a.adapter, None, 50).await;
    let headers: BTreeMap<String, _> = batches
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
    let news = &headers["<news@mailbox.example>"];
    assert!(news.list_unsubscribe);
    assert_eq!(news.list_id, None);
    assert!(!news.list_post);
    assert_eq!(news.precedence, None);
    assert_eq!(news.auto_submitted, None);
    assert!(!headers["<plain@mailbox.example>"].list_unsubscribe);
}
