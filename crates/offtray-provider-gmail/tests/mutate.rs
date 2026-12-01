//! Mutations: the label matrix, outcomes, batch limits, partial failures.
//! Every test ends by checking that no permanent-delete endpoint was called.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::BTreeSet;

use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, MutableFlag, MutationItemStatus, ProviderAdapter, ProviderMutation,
};
use offtray_testkit_gmail::{FakeGmail, Fault, FaultAction, FaultMatch, Route};

const BASE: i64 = 1_767_225_600_000;

fn labels(fake: &FakeGmail, id: &str) -> BTreeSet<String> {
    fake.message(id).unwrap().labels
}

fn set(items: &[&str]) -> BTreeSet<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

async fn mutate(a: &dyn ProviderAdapter, m: &ProviderMutation) -> Vec<MutationItemStatus> {
    a.mutate(m, &CancellationToken::new())
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|i| i.status)
        .collect()
}

#[tokio::test]
async fn mutation_matrix() {
    let fake = common::fake().await;
    let work = fake.create_label("Work");
    let a = common::connected(&fake).await;
    let ad = &*a.adapter;
    let key = "KEY";
    let cases: Vec<(&[&str], ProviderMutation, &[&str])> = vec![
        (
            &["INBOX", "UNREAD"],
            ProviderMutation::SetFlags {
                keys: vec![key.into()],
                add: vec![MutableFlag::Seen, MutableFlag::Flagged],
                remove: vec![],
            },
            &["INBOX", "STARRED"],
        ),
        (
            &["INBOX", "STARRED"],
            ProviderMutation::SetFlags {
                keys: vec![key.into()],
                add: vec![],
                remove: vec![MutableFlag::Seen, MutableFlag::Flagged],
            },
            &["INBOX", "UNREAD"],
        ),
        (
            &["INBOX", "CHAT"],
            ProviderMutation::Archive {
                keys: vec![key.into()],
            },
            &["CHAT"],
        ),
        (
            &["TRASH", "CHAT"],
            ProviderMutation::RestoreToInbox {
                keys: vec![key.into()],
            },
            &["CHAT", "INBOX"],
        ),
        (
            &["SPAM"],
            ProviderMutation::RestoreToInbox {
                keys: vec![key.into()],
            },
            &["INBOX"],
        ),
        (
            &[],
            ProviderMutation::RestoreToInbox {
                keys: vec![key.into()],
            },
            &["INBOX"],
        ),
        (
            &["INBOX", "IMPORTANT"],
            ProviderMutation::Trash {
                keys: vec![key.into()],
            },
            &["IMPORTANT", "TRASH"],
        ),
        (
            &["INBOX", "TRASH"],
            ProviderMutation::Spam {
                keys: vec![key.into()],
            },
            &["SPAM"],
        ),
        (
            &["INBOX", "CATEGORY_SOCIAL"],
            ProviderMutation::Move {
                keys: vec![key.into()],
                to_mailbox_key: work.clone(),
            },
            &["CATEGORY_SOCIAL", "Label_1"],
        ),
        (
            &["TRASH"],
            ProviderMutation::Move {
                keys: vec![key.into()],
                to_mailbox_key: "INBOX".into(),
            },
            &["INBOX"],
        ),
        (
            &["INBOX"],
            ProviderMutation::Move {
                keys: vec![key.into()],
                to_mailbox_key: "TRASH".into(),
            },
            &["TRASH"],
        ),
        (
            &["INBOX"],
            ProviderMutation::Move {
                keys: vec![key.into()],
                to_mailbox_key: "SPAM".into(),
            },
            &["SPAM"],
        ),
        (
            &["INBOX"],
            ProviderMutation::AddMailbox {
                keys: vec![key.into()],
                mailbox_key: work.clone(),
            },
            &["INBOX", "Label_1"],
        ),
        (
            &["INBOX", "Label_1"],
            ProviderMutation::RemoveMailbox {
                keys: vec![key.into()],
                mailbox_key: work.clone(),
            },
            &["INBOX"],
        ),
        (
            &["INBOX"],
            ProviderMutation::RemoveMailbox {
                keys: vec![key.into()],
                mailbox_key: "INBOX".into(),
            },
            &[],
        ),
        (
            &["INBOX"],
            ProviderMutation::AddMailbox {
                keys: vec![key.into()],
                mailbox_key: "IMPORTANT".into(),
            },
            &["IMPORTANT", "INBOX"],
        ),
    ];
    assert_eq!(work, "Label_1");
    for (i, (start, mutation, end)) in cases.into_iter().enumerate() {
        let id = common::deliver(
            &fake,
            &format!("c{i}"),
            start,
            BASE + i64::try_from(i).unwrap(),
        );
        let m = match mutation {
            ProviderMutation::SetFlags { add, remove, .. } => ProviderMutation::SetFlags {
                keys: vec![id.clone()],
                add,
                remove,
            },
            ProviderMutation::Archive { .. } => ProviderMutation::Archive {
                keys: vec![id.clone()],
            },
            ProviderMutation::RestoreToInbox { .. } => ProviderMutation::RestoreToInbox {
                keys: vec![id.clone()],
            },
            ProviderMutation::Trash { .. } => ProviderMutation::Trash {
                keys: vec![id.clone()],
            },
            ProviderMutation::Spam { .. } => ProviderMutation::Spam {
                keys: vec![id.clone()],
            },
            ProviderMutation::Move { to_mailbox_key, .. } => ProviderMutation::Move {
                keys: vec![id.clone()],
                to_mailbox_key,
            },
            ProviderMutation::AddMailbox { mailbox_key, .. } => ProviderMutation::AddMailbox {
                keys: vec![id.clone()],
                mailbox_key,
            },
            ProviderMutation::RemoveMailbox { mailbox_key, .. } => {
                ProviderMutation::RemoveMailbox {
                    keys: vec![id.clone()],
                    mailbox_key,
                }
            }
        };
        assert_eq!(
            mutate(ad, &m).await,
            vec![MutationItemStatus::Applied],
            "case {i}"
        );
        assert_eq!(labels(&fake, &id), set(end), "case {i}");
        assert_eq!(
            mutate(ad, &m).await,
            vec![MutationItemStatus::Noop],
            "case {i} repeated"
        );
    }
    common::assert_no_delete(&fake);
}

#[tokio::test]
async fn invalid_targets_are_whole_request_errors_that_change_nothing() {
    let fake = common::fake().await;
    let id = common::deliver(&fake, "m", &["INBOX"], BASE);
    let a = common::connected(&fake).await;
    let before = labels(&fake, &id);
    let cancel = CancellationToken::new();
    let k = vec![id.clone()];
    for (m, category) in [
        (
            ProviderMutation::Move {
                keys: k.clone(),
                to_mailbox_key: "SENT".into(),
            },
            ErrorCategory::Permanent,
        ),
        (
            ProviderMutation::Move {
                keys: k.clone(),
                to_mailbox_key: "DRAFT".into(),
            },
            ErrorCategory::Permanent,
        ),
        (
            ProviderMutation::AddMailbox {
                keys: k.clone(),
                mailbox_key: "TRASH".into(),
            },
            ErrorCategory::Permanent,
        ),
        (
            ProviderMutation::RemoveMailbox {
                keys: k.clone(),
                mailbox_key: "SPAM".into(),
            },
            ErrorCategory::Permanent,
        ),
        (
            ProviderMutation::Move {
                keys: k.clone(),
                to_mailbox_key: "Label_404".into(),
            },
            ErrorCategory::NotFound,
        ),
        (
            ProviderMutation::AddMailbox {
                keys: k.clone(),
                mailbox_key: "CHAT".into(),
            },
            ErrorCategory::NotFound,
        ),
        (
            ProviderMutation::AddMailbox {
                keys: k.clone(),
                mailbox_key: "../x".into(),
            },
            ErrorCategory::NotFound,
        ),
    ] {
        let e = a.adapter.mutate(&m, &cancel).await.unwrap_err();
        assert_eq!(e.category, category, "{m:?}");
    }
    assert_eq!(labels(&fake, &id), before);
    assert!(
        !fake
            .requests()
            .iter()
            .any(|r| matches!(r.route, Route::MessagesModify | Route::MessagesBatchModify))
    );
}

#[tokio::test]
async fn outcomes_follow_request_order_with_not_found_and_noop() {
    let fake = common::fake().await;
    let a1 = common::deliver(&fake, "a", &["INBOX", "UNREAD"], BASE);
    let b1 = common::deliver(&fake, "b", &["INBOX"], BASE + 1);
    let gone = common::deliver(&fake, "gone", &["INBOX"], BASE + 2);
    let ad = common::connected(&fake).await;
    fake.delete_message(&gone);
    let out = ad
        .adapter
        .mutate(
            &ProviderMutation::SetFlags {
                keys: vec![
                    a1.clone(),
                    gone.clone(),
                    b1.clone(),
                    "bad key".into(),
                    a1.clone(),
                ],
                add: vec![MutableFlag::Seen],
                remove: vec![],
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let got: Vec<(String, MutationItemStatus)> =
        out.items.into_iter().map(|i| (i.key, i.status)).collect();
    assert_eq!(
        got,
        vec![
            (a1.clone(), MutationItemStatus::Applied),
            (gone, MutationItemStatus::NotFound),
            (b1, MutationItemStatus::Noop),
            ("bad key".to_owned(), MutationItemStatus::NotFound),
            (a1, MutationItemStatus::Applied),
        ]
    );
    // Few changes go out as single modify calls.
    let log = fake.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.route == Route::MessagesModify)
            .count(),
        1
    );
    assert_eq!(
        log.iter()
            .filter(|r| r.route == Route::MessagesBatchModify)
            .count(),
        0
    );
    common::assert_no_delete(&fake);
}

fn many(fake: &FakeGmail, n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            common::deliver(
                fake,
                &format!("bulk{i}"),
                &["INBOX"],
                BASE + i64::try_from(i).unwrap(),
            )
        })
        .collect()
}

#[tokio::test]
async fn large_mutations_use_batch_modify_within_its_limit() {
    let fake = common::fake().await;
    let ids = many(&fake, 1_234);
    let a = common::connected(&fake).await;
    fake.clear_requests();
    let statuses = mutate(
        &*a.adapter,
        &ProviderMutation::Archive { keys: ids.clone() },
    )
    .await;
    assert!(statuses.iter().all(|s| *s == MutationItemStatus::Applied));
    let log = fake.requests();
    assert_eq!(
        log.iter()
            .filter(|r| r.route == Route::MessagesBatchModify)
            .count(),
        2
    );
    assert_eq!(
        log.iter()
            .filter(|r| r.route == Route::MessagesModify)
            .count(),
        0
    );
    assert!(ids.iter().all(|id| !labels(&fake, id).contains("INBOX")));
    // Ten or more changes always go out in batches.
    let ten = mutate(
        &*a.adapter,
        &ProviderMutation::RestoreToInbox {
            keys: ids[..10].to_vec(),
        },
    )
    .await;
    assert!(ten.iter().all(|s| *s == MutationItemStatus::Applied));
    assert_eq!(
        fake.requests()
            .iter()
            .filter(|r| r.route == Route::MessagesBatchModify)
            .count(),
        3
    );
    common::assert_no_delete(&fake);
}

#[tokio::test]
async fn partial_batch_failures_are_per_item() {
    let fake = common::fake().await;
    let ids = many(&fake, 1_500);
    let a = common::connected(&fake).await;
    // The second chunk fails with a server error.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesBatchModify),
            FaultAction::server_error(503),
        )
        .after(1)
        .once(),
    );
    let out = a
        .adapter
        .mutate(
            &ProviderMutation::Trash { keys: ids.clone() },
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    let applied = out
        .items
        .iter()
        .filter(|i| i.status == MutationItemStatus::Applied)
        .count();
    let failed: Vec<_> = out
        .items
        .iter()
        .filter(|i| i.status == MutationItemStatus::Failed)
        .collect();
    assert_eq!(applied, 1_000);
    assert_eq!(failed.len(), 500);
    assert!(failed.iter().all(|i| {
        i.error
            .as_ref()
            .is_some_and(|e| e.category == ErrorCategory::Transient)
    }));
    assert!(
        ids[..1_000]
            .iter()
            .all(|id| labels(&fake, id).contains("TRASH"))
    );
    assert!(
        ids[1_000..]
            .iter()
            .all(|id| labels(&fake, id).contains("INBOX"))
    );
    common::assert_no_delete(&fake);
}

#[tokio::test]
async fn first_chunk_failures_fail_the_request_and_404_falls_back_per_item() {
    let fake = common::fake().await;
    let ids = many(&fake, 12);
    let a = common::connected(&fake).await;
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesBatchModify),
            FaultAction::too_many_requests(Some("2")),
        )
        .once(),
    );
    let e = a
        .adapter
        .mutate(
            &ProviderMutation::Archive { keys: ids.clone() },
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    assert_eq!(e.retry_after, Some(std::time::Duration::from_secs(2)));
    assert!(ids.iter().all(|id| labels(&fake, id).contains("INBOX")));

    // A 404 from batchModify (a message vanished after it was read): per-item modify.
    tokio::time::sleep(std::time::Duration::from_secs(2)).await;
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessagesBatchModify),
            FaultAction::GoogleError {
                status: 404,
                reason: "notFound".to_owned(),
                message: "Requested entity was not found.".to_owned(),
                retry_after: None,
            },
        )
        .once(),
    );
    fake.clear_requests();
    let statuses = mutate(
        &*a.adapter,
        &ProviderMutation::Archive { keys: ids.clone() },
    )
    .await;
    assert!(statuses.iter().all(|s| *s == MutationItemStatus::Applied));
    assert_eq!(
        fake.requests()
            .iter()
            .filter(|r| r.route == Route::MessagesModify)
            .count(),
        12
    );
    common::assert_no_delete(&fake);
}

#[tokio::test]
async fn cancelled_mutation_changes_nothing() {
    let fake = common::fake().await;
    let id = common::deliver(&fake, "m", &["INBOX"], BASE);
    let a = common::connected(&fake).await;
    let gone = CancellationToken::new();
    gone.cancel();
    let e = a
        .adapter
        .mutate(
            &ProviderMutation::Archive {
                keys: vec![id.clone()],
            },
            &gone,
        )
        .await
        .unwrap_err();
    assert!(e.is_cancelled());
    assert!(labels(&fake, &id).contains("INBOX"));
}
