//! Mutations against the fake: flags as `PATCH`, archive, restore, trash,
//! junk and move as folder moves, copy, exact outcomes, and never a
//! permanent delete.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use offtray_contracts::ErrorCategory;
use offtray_contracts::provider::{
    CancellationToken, MutableFlag, MutationItemStatus, MutationOutcome, ProviderAdapter,
    ProviderMutation,
};
use offtray_testkit_graph::{
    FakeGraph, FakeOptions, Fault, FaultAction, FaultMatch, FlagStatus, Route,
};

const T0: i64 = 1_768_478_400_000;

type Make = fn(Vec<String>, String) -> ProviderMutation;

async fn mutate(a: &common::Account, m: ProviderMutation) -> MutationOutcome {
    a.adapter
        .mutate(&m, &CancellationToken::new())
        .await
        .unwrap()
}

fn key(fake: &FakeGraph, folder: &str, id: &str) -> String {
    format!("{}~{id}", fake.well_known_id(folder).unwrap())
}

fn folder_of(fake: &FakeGraph, id: &str) -> String {
    fake.message(id).unwrap().folder
}

#[tokio::test]
async fn flags_are_patched_and_repeats_are_noops() {
    let fake = common::fake().await;
    let id = common::deliver(&fake, "m1", "inbox", T0);
    let a = common::connected(&fake).await;
    let k = key(&fake, "inbox", &id);
    let set = ProviderMutation::SetFlags {
        keys: vec![k.clone()],
        add: vec![MutableFlag::Seen, MutableFlag::Flagged],
        remove: Vec::new(),
    };
    let out = mutate(&a, set.clone()).await;
    assert_eq!(out.items[0].status, MutationItemStatus::Applied);
    assert_eq!(out.items[0].new_key, None);
    let m = fake.message(&id).unwrap();
    assert!(m.is_read);
    assert_eq!(m.flag, FlagStatus::Flagged);
    assert_eq!(
        mutate(&a, set).await.items[0].status,
        MutationItemStatus::Noop
    );
    let off = ProviderMutation::SetFlags {
        keys: vec![k],
        add: Vec::new(),
        remove: vec![MutableFlag::Flagged],
    };
    assert_eq!(
        mutate(&a, off).await.items[0].status,
        MutationItemStatus::Applied
    );
    assert_eq!(fake.message(&id).unwrap().flag, FlagStatus::NotFlagged);
    assert!(fake.message(&id).unwrap().is_read, "seen untouched");
    let patches = fake
        .requests()
        .iter()
        .filter(|r| r.route == Route::MessagePatch)
        .count();
    assert_eq!(patches, 2, "a noop sends nothing");
}

#[tokio::test]
async fn folder_moves_report_new_keys_and_never_delete() {
    let fake = common::fake().await;
    let id = common::deliver(&fake, "m1", "inbox", T0);
    let a = common::connected(&fake).await;
    let user = fake.create_folder("Receipts");
    let steps: [(&str, Make, String); 6] = [
        (
            "archive",
            |k, _| ProviderMutation::Archive { keys: k },
            String::new(),
        ),
        (
            "inbox",
            |k, _| ProviderMutation::RestoreToInbox { keys: k },
            String::new(),
        ),
        (
            "junkemail",
            |k, _| ProviderMutation::Spam { keys: k },
            String::new(),
        ),
        (
            "inbox",
            |k, _| ProviderMutation::RestoreToInbox { keys: k },
            String::new(),
        ),
        (
            "deleteditems",
            |k, _| ProviderMutation::Trash { keys: k },
            String::new(),
        ),
        (
            "",
            |k, t| ProviderMutation::Move {
                keys: k,
                to_mailbox_key: t,
            },
            user.clone(),
        ),
    ];
    let mut current = key(&fake, "inbox", &id);
    for (well_known, make, target) in steps {
        let dest = if well_known.is_empty() {
            target.clone()
        } else {
            fake.well_known_id(well_known).unwrap()
        };
        let out = mutate(&a, make(vec![current.clone()], target.clone())).await;
        let item = &out.items[0];
        assert_eq!(item.status, MutationItemStatus::Applied, "{well_known}");
        let new_key = format!("{dest}~{id}");
        assert_eq!(item.new_key.as_deref(), Some(new_key.as_str()));
        assert_eq!(item.new_mailbox_key.as_deref(), Some(dest.as_str()));
        assert_eq!(folder_of(&fake, &id), dest, "{well_known}");
        // Repeating it is a noop.
        let again = mutate(&a, make(vec![new_key.clone()], target)).await;
        assert_eq!(again.items[0].status, MutationItemStatus::Noop);
        assert_eq!(again.items[0].new_key, None);
        current = new_key;
    }
    assert_eq!(
        fake.message(&id).map(|m| m.id),
        Some(id),
        "immutable id kept"
    );
    common::assert_never_deletes_mail(&fake);
    assert_eq!(fake.deletes().len(), 0);
}

#[tokio::test]
async fn add_mailbox_copies_and_remove_mailbox_is_unsupported() {
    let fake = common::fake().await;
    let id = common::deliver(&fake, "m1", "inbox", T0);
    let a = common::connected(&fake).await;
    let user = fake.create_folder("Receipts");
    let k = key(&fake, "inbox", &id);
    let out = mutate(
        &a,
        ProviderMutation::AddMailbox {
            keys: vec![k.clone()],
            mailbox_key: user.clone(),
        },
    )
    .await;
    let item = &out.items[0];
    assert_eq!(item.status, MutationItemStatus::Applied);
    let new_key = item.new_key.clone().unwrap();
    assert!(new_key.starts_with(&format!("{user}~")));
    assert_ne!(new_key, format!("{user}~{id}"), "a copy has its own id");
    assert_eq!(folder_of(&fake, &id), fake.well_known_id("inbox").unwrap());
    assert_eq!(fake.find_by_message_id("<m1@mailbox.example>").len(), 2);
    // Copying into the folder the message is already in is a noop.
    let again = mutate(
        &a,
        ProviderMutation::AddMailbox {
            keys: vec![new_key.clone()],
            mailbox_key: user.clone(),
        },
    )
    .await;
    assert_eq!(again.items[0].status, MutationItemStatus::Noop);
    let e = a
        .adapter
        .mutate(
            &ProviderMutation::RemoveMailbox {
                keys: vec![new_key],
                mailbox_key: user,
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Unsupported);
    common::assert_never_deletes_mail(&fake);
}

#[tokio::test]
async fn outcomes_are_exact_and_in_order() {
    let fake = common::fake().await;
    let a_id = common::deliver(&fake, "a", "inbox", T0);
    let gone_id = common::deliver(&fake, "gone", "inbox", T0);
    let b_id = common::deliver(&fake, "b", "inbox", T0);
    let a = common::connected(&fake).await;
    fake.delete_message(&gone_id);
    let keys = vec![
        key(&fake, "inbox", &a_id),
        key(&fake, "inbox", &gone_id),
        "not-a-key".to_owned(),
        key(&fake, "inbox", &b_id),
        key(&fake, "inbox", &a_id),
    ];
    let out = mutate(&a, ProviderMutation::Archive { keys: keys.clone() }).await;
    let got: Vec<(&str, MutationItemStatus)> = out
        .items
        .iter()
        .map(|i| (i.key.as_str(), i.status))
        .collect();
    assert_eq!(
        got,
        vec![
            (keys[0].as_str(), MutationItemStatus::Applied),
            (keys[1].as_str(), MutationItemStatus::NotFound),
            (keys[2].as_str(), MutationItemStatus::NotFound),
            (keys[3].as_str(), MutationItemStatus::Applied),
            (keys[4].as_str(), MutationItemStatus::Applied),
        ]
    );
    // An unknown target fails every item with not_found, changing nothing.
    let out = mutate(
        &a,
        ProviderMutation::Move {
            keys: vec![key(&fake, "archive", &a_id)],
            to_mailbox_key: "AAMkNoSuchFolder=".to_owned(),
        },
    )
    .await;
    assert_eq!(out.items[0].status, MutationItemStatus::Failed);
    assert_eq!(
        out.items[0].error.as_ref().map(|e| e.category),
        Some(ErrorCategory::NotFound)
    );
    assert_eq!(
        folder_of(&fake, &a_id),
        fake.well_known_id("archive").unwrap()
    );
}

#[tokio::test]
async fn a_mailbox_without_archive_declares_it_and_refuses_archive() {
    let fake = common::fake_with(FakeOptions {
        with_archive: false,
        ..FakeOptions::plain(common::OWNER)
    })
    .await;
    let id = common::deliver(&fake, "m1", "inbox", T0);
    let a = common::connected(&fake).await;
    assert!(!a.adapter.capabilities().archive);
    let e = a
        .adapter
        .mutate(
            &ProviderMutation::Archive {
                keys: vec![key(&fake, "inbox", &id)],
            },
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Unsupported);
    assert_eq!(folder_of(&fake, &id), fake.well_known_id("inbox").unwrap());
}

#[tokio::test]
async fn throttling_fails_the_call_before_anything_and_items_after() {
    let fake = common::fake().await;
    let one = common::deliver(&fake, "one", "inbox", T0);
    let two = common::deliver(&fake, "two", "inbox", T0);
    let a = common::connected(&fake).await;
    let keys = vec![key(&fake, "inbox", &one), key(&fake, "inbox", &two)];
    // The first move is throttled: nothing was applied, so the whole call
    // fails and the engine retries it later.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessageMove),
            FaultAction::throttled(Some("0")),
        )
        .once(),
    );
    let e = a
        .adapter
        .mutate(
            &ProviderMutation::Trash { keys: keys.clone() },
            &CancellationToken::new(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::RateLimited);
    // The second move is throttled after the first was applied: per-item.
    fake.inject(
        Fault::new(
            FaultMatch::route(Route::MessageMove),
            FaultAction::throttled(Some("0")),
        )
        .after(1)
        .once(),
    );
    let out = mutate(&a, ProviderMutation::Trash { keys }).await;
    assert_eq!(out.items[0].status, MutationItemStatus::Applied);
    assert_eq!(out.items[1].status, MutationItemStatus::Failed);
    assert_eq!(
        out.items[1].error.as_ref().map(|e| e.category),
        Some(ErrorCategory::RateLimited)
    );
    common::assert_never_deletes_mail(&fake);
}

#[tokio::test]
async fn calls_before_connect_and_cancelled_calls_do_nothing() {
    let fake = common::fake().await;
    let id = common::deliver(&fake, "m1", "inbox", T0);
    let a = common::account(&fake);
    let m = ProviderMutation::Trash {
        keys: vec![key(&fake, "inbox", &id)],
    };
    let e = a
        .adapter
        .mutate(&m, &CancellationToken::new())
        .await
        .unwrap_err();
    assert_eq!(e.category, ErrorCategory::Transient);
    a.adapter.connect(&CancellationToken::new()).await.unwrap();
    let gone = CancellationToken::new();
    gone.cancel();
    assert!(
        a.adapter
            .mutate(&m, &gone)
            .await
            .unwrap_err()
            .is_cancelled()
    );
    assert_eq!(folder_of(&fake, &id), fake.well_known_id("inbox").unwrap());
}
