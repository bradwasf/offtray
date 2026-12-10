//! App-only folders (ADR 0025): folder and rule bookkeeping, routing at
//! ingest with its precedence, skip-inbox views and counts, the folder
//! view, merges, cascades and the apply-to-existing bound.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::similar_names,
    clippy::items_after_statements,
    clippy::many_single_char_names,
    clippy::assert_is_empty
)]

mod common;

use common::{HOUR, TestStore, at, folders_account, labels_account, msg, open_test_store};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::domain::{EmailAddress, Priority};
use offtray_contracts::folders::{FolderRuleKind, MAX_APPLY_TO_EXISTING, Topic};
use offtray_contracts::ids::{AccountId, ConversationId, FolderId};
use offtray_contracts::provider::ProviderMessage;
use offtray_storage::StorageError;
use offtray_storage::repos::folders::{FolderPatch, Membership, NewFolderRule, Routed};
use offtray_storage::repos::messages::UpsertOptions;

fn from(address: &str) -> EmailAddress {
    EmailAddress {
        name: None,
        address: address.to_owned(),
    }
}

fn rule(kind: FolderRuleKind, value: &str, account: Option<&AccountId>) -> NewFolderRule {
    NewFolderRule {
        kind,
        value: value.to_owned(),
        account_id: account.cloned(),
        apply_to_existing: false,
    }
}

/// Insert `m` (with `topic`) and route it, as the sync engine does.
fn deliver(
    tx: &offtray_storage::Tx<'_>,
    account: &AccountId,
    m: &ProviderMessage,
    topic: Option<Topic>,
) -> Result<(ConversationId, Option<Routed>), StorageError> {
    let r = tx.messages().upsert(
        account,
        m,
        &UpsertOptions {
            topic,
            ..UpsertOptions::default()
        },
    )?;
    let routed = if r.created {
        tx.folders().route_new_message(&r.message_id)?
    } else {
        None
    };
    Ok((r.conversation_id, routed))
}

async fn folder(t: &TestStore, name: &str, skip: bool) -> FolderId {
    let name = name.to_owned();
    t.w(move |tx| Ok(tx.folders().create(&name, 0, skip)?.id))
        .await
}

async fn view(t: &TestStore, v: ViewId) -> Vec<ConversationId> {
    t.store
        .list_conversations(ConversationListQuery {
            view: Some(v),
            ..ConversationListQuery::default()
        })
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.id)
        .collect()
}

async fn in_folder(t: &TestStore, f: &FolderId) -> Vec<ConversationId> {
    t.store
        .list_conversations(ConversationListQuery {
            folder_id: Some(f.clone()),
            ..ConversationListQuery::default()
        })
        .await
        .unwrap()
        .items
        .into_iter()
        .map(|c| c.id)
        .collect()
}

#[tokio::test]
async fn folders_are_unique_ignoring_case_ordered_and_bounded() {
    let t = open_test_store().await;
    let a = folder(&t, "Receipts", false).await;
    let b = folder(&t, "  Newsletters  ", true).await;
    let dup = t
        .store
        .transaction(|tx| tx.folders().create("RECEIPTS", 1, false))
        .await;
    assert!(matches!(dup, Err(StorageError::Conflict(_))));
    let blank = t
        .store
        .transaction(|tx| tx.folders().create("   ", 1, false))
        .await;
    assert!(matches!(blank, Err(StorageError::Validation(_))));

    let list = t.r(|rx| rx.folders().list()).await;
    assert_eq!(list.len(), 2);
    assert_eq!(list[1].name.as_str(), "Newsletters");
    assert_eq!((list[0].position, list[1].position), (0, 1));

    // Rename onto another folder's name (any case) conflicts; onto its own is fine.
    let (b2, a2) = (b.clone(), a.clone());
    let clash = t
        .store
        .transaction(move |tx| {
            tx.folders().update(
                &b2,
                &FolderPatch {
                    name: Some("receipts".into()),
                    ..FolderPatch::default()
                },
            )
        })
        .await;
    assert!(matches!(clash, Err(StorageError::Conflict(_))));
    let renamed = t
        .w(move |tx| {
            tx.folders().update(
                &a2,
                &FolderPatch {
                    name: Some("RECEIPTS".into()),
                    color_index: Some(3),
                    ..FolderPatch::default()
                },
            )
        })
        .await;
    assert_eq!(renamed.name.as_str(), "RECEIPTS");
    assert_eq!(renamed.color_index, 3);

    // Moving renumbers; a position past the end is clamped.
    let c = folder(&t, "Travel", false).await;
    let c2 = c.clone();
    t.w(move |tx| {
        tx.folders().update(
            &c2,
            &FolderPatch {
                position: Some(0),
                ..FolderPatch::default()
            },
        )
    })
    .await;
    let order: Vec<(FolderId, u64)> = t
        .r(|rx| rx.folders().list())
        .await
        .into_iter()
        .map(|f| (f.id, f.position))
        .collect();
    assert_eq!(order, vec![(c.clone(), 0), (a.clone(), 1), (b.clone(), 2)]);
    let a3 = a.clone();
    t.w(move |tx| {
        tx.folders().update(
            &a3,
            &FolderPatch {
                position: Some(99),
                ..FolderPatch::default()
            },
        )
    })
    .await;
    let c3 = c.clone();
    t.w(move |tx| tx.folders().delete(&c3)).await;
    let order: Vec<(FolderId, u64)> = t
        .r(|rx| rx.folders().list())
        .await
        .into_iter()
        .map(|f| (f.id, f.position))
        .collect();
    assert_eq!(order, vec![(b.clone(), 0), (a.clone(), 1)]);

    // At most 100 folders.
    t.w(|tx| {
        for i in 0..98 {
            tx.folders().create(&format!("Folder {i}"), 0, false)?;
        }
        Ok(())
    })
    .await;
    let full = t
        .store
        .transaction(|tx| tx.folders().create("One too many", 0, false))
        .await;
    assert!(matches!(full, Err(StorageError::Conflict(_))));
    let missing = FolderId::new("nope").unwrap();
    let gone = t
        .store
        .transaction(move |tx| tx.folders().delete(&missing))
        .await;
    assert!(matches!(gone, Err(StorageError::NotFound(_))));
}

#[tokio::test]
async fn rules_are_unique_per_account_and_bounded() {
    let t = open_test_store().await;
    let f = folder(&t, "News", false).await;
    let g = folder(&t, "Other", false).await;
    let a = t.w(|tx| Ok(labels_account(tx, "alpha"))).await;
    let (f1, a1) = (f.clone(), a.clone());
    t.w(move |tx| {
        tx.folders()
            .create_rule(&f1, &rule(FolderRuleKind::Sender, "news@example.org", None))?;
        // The same value for one account is a different rule.
        tx.folders().create_rule(
            &f1,
            &rule(FolderRuleKind::Sender, "news@example.org", Some(&a1)),
        )
    })
    .await;
    // One sender routes to one folder: the same kind/value/account in another folder conflicts.
    let g1 = g.clone();
    let dup = t
        .store
        .transaction(move |tx| {
            tx.folders()
                .create_rule(&g1, &rule(FolderRuleKind::Sender, "news@example.org", None))
        })
        .await;
    assert!(matches!(dup, Err(StorageError::Conflict(_))));
    let f2 = f.clone();
    let bad_topic = t
        .store
        .transaction(move |tx| {
            tx.folders()
                .create_rule(&f2, &rule(FolderRuleKind::Topic, "spam", None))
        })
        .await;
    assert!(matches!(bad_topic, Err(StorageError::Validation(_))));
    let f3 = f.clone();
    let ghost = AccountId::new("ghost").unwrap();
    let no_account = t
        .store
        .transaction(move |tx| {
            tx.folders().create_rule(
                &f3,
                &rule(FolderRuleKind::Domain, "example.org", Some(&ghost)),
            )
        })
        .await;
    assert!(matches!(no_account, Err(StorageError::NotFound(_))));

    let listed = t.r(|rx| rx.folders().list()).await;
    assert_eq!(listed[0].rules.len(), 2);
    assert_eq!(listed[0].rules[1].account_id.as_ref(), Some(&a));

    // At most 1,000 rules across every folder.
    let f4 = f.clone();
    t.w(move |tx| {
        for i in 0..998 {
            tx.folders().create_rule(
                &f4,
                &rule(FolderRuleKind::Domain, &format!("d{i}.example.com"), None),
            )?;
        }
        Ok(())
    })
    .await;
    let f5 = f.clone();
    let full = t
        .store
        .transaction(move |tx| {
            tx.folders()
                .create_rule(&f5, &rule(FolderRuleKind::Domain, "last.example.com", None))
        })
        .await;
    assert!(matches!(full, Err(StorageError::Conflict(_))));

    // Deleting a rule needs the right folder.
    let rule_id = listed[0].rules[0].id.clone();
    let (g2, r2) = (g.clone(), rule_id.clone());
    let wrong = t
        .store
        .transaction(move |tx| tx.folders().delete_rule(&g2, &r2))
        .await;
    assert!(matches!(wrong, Err(StorageError::NotFound(_))));
    t.w(move |tx| tx.folders().delete_rule(&f, &rule_id)).await;
}

#[tokio::test]
async fn routing_precedence_is_by_specificity() {
    let t = open_test_store().await;
    let sender = folder(&t, "Sender", false).await;
    let parent = folder(&t, "Parent domain", false).await;
    let child = folder(&t, "Child domain", false).await;
    let topic = folder(&t, "Topic", false).await;
    let global = folder(&t, "Global", false).await;
    let mine = folder(&t, "Mine", false).await;
    let (s, p, c, tp, gl, mi) = (
        sender.clone(),
        parent.clone(),
        child.clone(),
        topic.clone(),
        global.clone(),
        mine.clone(),
    );
    let routed = t
        .w(move |tx| {
            let a = labels_account(tx, "alpha");
            let b = folders_account(tx, "beta");
            let fs = tx.folders();
            fs.create_rule(
                &s,
                &rule(FolderRuleKind::Sender, "boss@shop.example.com", None),
            )?;
            fs.create_rule(&p, &rule(FolderRuleKind::Domain, "example.com", None))?;
            fs.create_rule(&c, &rule(FolderRuleKind::Domain, "shop.example.com", None))?;
            fs.create_rule(&tp, &rule(FolderRuleKind::Topic, "newsletter", None))?;
            fs.create_rule(&gl, &rule(FolderRuleKind::Domain, "example.net", None))?;
            fs.create_rule(&mi, &rule(FolderRuleKind::Domain, "example.net", Some(&a)))?;
            let mut out = Vec::new();
            let mut go = |acct: &AccountId, key: &str, address: &str, t: Option<Topic>| {
                let m = msg(key).from(from(address)).build();
                let (_, r) = deliver(tx, acct, &m, t).unwrap();
                out.push(r.map(|r| r.folder_id));
            };
            // Sender beats every domain and topic; matching is case-insensitive.
            go(&a, "m1", "Boss@Shop.Example.COM", Some(Topic::Newsletter));
            // The longest matching domain wins, subdomains included.
            go(
                &a,
                "m2",
                "x@deals.shop.example.com",
                Some(Topic::Newsletter),
            );
            go(&a, "m3", "x@mail.example.com", None);
            // A look-alike is not a subdomain: `workshop.example.com` ends with
            // the text `shop.example.com` but only `example.com` matches it.
            go(&a, "m4", "x@workshop.example.com", None);
            // Topic only when no sender or domain rule matches.
            go(&a, "m5", "x@example.org", Some(Topic::Newsletter));
            go(&a, "m6", "x@example.org", Some(Topic::Notification));
            // Account-specific beats every-account for the same value.
            go(&a, "m7", "x@example.net", None);
            go(&b, "m8", "x@example.net", None);
            Ok(out)
        })
        .await;
    assert_eq!(
        routed,
        vec![
            Some(sender),
            Some(child),
            Some(parent.clone()),
            Some(parent),
            Some(topic),
            None,
            Some(mine),
            Some(global),
        ]
    );
}

#[tokio::test]
async fn routing_respects_membership_opt_out_and_placement() {
    let t = open_test_store().await;
    let news = folder(&t, "News", true).await;
    let other = folder(&t, "Other", false).await;
    let (n, o) = (news.clone(), other.clone());
    let out = t
        .w(move |tx| {
            let a = labels_account(tx, "alpha");
            tx.folders()
                .create_rule(&n, &rule(FolderRuleKind::Domain, "example.org", None))?;
            // Sent mail never routes.
            let sent = msg("s1")
                .mailboxes(&["SENT"])
                .from(from("me@example.org"))
                .build();
            let (_, r_sent) = deliver(tx, &a, &sent, None)?;
            // Archived (not inbox-placed) mail never routes.
            let arch = msg("s2").mailboxes(&[]).from(from("x@example.org")).build();
            let (_, r_arch) = deliver(tx, &a, &arch, None)?;
            // A conversation filed by hand keeps its folder.
            let first = msg("t1").thread("T1").from(from("x@example.com")).build();
            let (c1, _) = deliver(tx, &a, &first, None)?;
            tx.folders().set_folder(&c1, Some(&o), None)?;
            let second = msg("t2").thread("T1").from(from("x@example.org")).build();
            let (_, r_kept) = deliver(tx, &a, &second, None)?;
            // A conversation taken out by hand is not filed again.
            let first = msg("u1").thread("U1").from(from("x@example.org")).build();
            let (c2, r_first) = deliver(tx, &a, &first, None)?;
            tx.folders().set_folder(&c2, None, None)?;
            let second = msg("u2").thread("U1").from(from("x@example.org")).build();
            let (_, r_opted) = deliver(tx, &a, &second, None)?;
            // Re-upserting a known message does not route (`created` is false).
            let again = deliver(tx, &a, &second, None)?.1;
            Ok((
                r_sent,
                r_arch,
                r_kept,
                r_first.map(|r| r.skip_inbox),
                r_opted,
                again,
                tx.folders().membership(&c1)?,
                tx.folders().membership(&c2)?,
            ))
        })
        .await;
    assert_eq!(out.0, None);
    assert_eq!(out.1, None);
    assert_eq!(out.2, None);
    assert_eq!(out.3, Some(true));
    assert_eq!(out.4, None);
    assert_eq!(out.5, None);
    assert_eq!(out.6, Some(Membership::Folder(other)));
    assert_eq!(out.7, Some(Membership::OptedOut));
}

#[tokio::test]
async fn topic_is_stored_once_and_summarised() {
    let t = open_test_store().await;
    let (id, topic_after) = t
        .w(|tx| {
            let a = labels_account(tx, "alpha");
            let m = msg("k1").build();
            let r = tx.messages().upsert(
                &a,
                &m,
                &UpsertOptions {
                    topic: Some(Topic::MailingList),
                    ..UpsertOptions::default()
                },
            )?;
            // A later upsert of the known message keeps the first topic.
            tx.messages().upsert(
                &a,
                &m,
                &UpsertOptions {
                    topic: Some(Topic::Newsletter),
                    ..UpsertOptions::default()
                },
            )?;
            let plain = tx
                .messages()
                .upsert(&a, &msg("k2").build(), &UpsertOptions::default())?;
            Ok((
                r.message_id,
                tx.messages().get(&plain.message_id, None)?.unwrap().topic,
            ))
        })
        .await;
    let got = t.r(move |rx| rx.messages().get(&id, None)).await.unwrap();
    assert_eq!(got.topic, Some(Topic::MailingList));
    assert_eq!(topic_after, None);
}

#[tokio::test]
async fn skip_inbox_folders_leave_inbox_views_and_counts() {
    let t = open_test_store().await;
    let skip = folder(&t, "Skip", true).await;
    let keep = folder(&t, "Keep", false).await;
    let now = t.clock.ms();
    let (sk, kp) = (skip.clone(), keep.clone());
    let (a, c) = t
        .w(move |tx| {
            let a = labels_account(tx, "alpha");
            let mut c = Vec::new();
            for key in ["c0", "c1", "c2", "c3", "c4", "c5"] {
                let m = msg(key).mailboxes(&["INBOX"]).seen(false).build();
                c.push(
                    tx.messages()
                        .upsert(&a, &m, &UpsertOptions::default())?
                        .conversation_id,
                );
            }
            // c0: skip-inbox folder, high priority. c1: plain folder.
            tx.folders().set_folder(&c[0], Some(&sk), None)?;
            tx.conversations()
                .set_priority(&c[0], Priority::High, None)?;
            tx.folders().set_folder(&c[1], Some(&kp), None)?;
            // c2: in the skip folder but snoozed: not in the folder view.
            tx.folders().set_folder(&c[2], Some(&sk), None)?;
            tx.snoozes().snooze(&c[2], at(now + HOUR), "UTC", None)?;
            // c3: in the skip folder, only in trash: not in the folder view.
            tx.messages().upsert(
                &a,
                &msg("c3").mailboxes(&["TRASH"]).build(),
                &UpsertOptions::default(),
            )?;
            tx.folders().set_folder(&c[3], Some(&sk), None)?;
            // c4: in the skip folder, read, archived (Done): stays in the folder.
            tx.messages().upsert(
                &a,
                &msg("c4").mailboxes(&[]).seen(true).build(),
                &UpsertOptions::default(),
            )?;
            tx.folders().set_folder(&c[4], Some(&sk), None)?;
            // c5: opted out: an ordinary inbox conversation.
            tx.folders().set_folder(&c[5], None, None)?;
            Ok((a, c))
        })
        .await;
    let inbox = view(&t, ViewId::Inbox).await;
    assert!(!inbox.contains(&c[0]));
    assert!(inbox.contains(&c[1]));
    assert!(inbox.contains(&c[5]));
    assert!(!view(&t, ViewId::Unread).await.contains(&c[0]));
    assert!(view(&t, ViewId::Priority).await.is_empty());
    assert!(view(&t, ViewId::Done).await.contains(&c[4]));

    let listed = in_folder(&t, &skip).await;
    assert_eq!(listed, vec![c[4].clone(), c[0].clone()]);
    assert_eq!(in_folder(&t, &keep).await, vec![c[1].clone()]);
    // Account narrowing applies; an unknown folder is NotFound.
    let other = AccountId::new("other").unwrap();
    let narrowed = t
        .store
        .list_conversations(ConversationListQuery {
            folder_id: Some(skip.clone()),
            account_id: Some(other),
            ..ConversationListQuery::default()
        })
        .await
        .unwrap();
    assert!(narrowed.items.is_empty());
    let unknown = t
        .store
        .list_conversations(ConversationListQuery {
            folder_id: Some(FolderId::new("nope").unwrap()),
            ..ConversationListQuery::default()
        })
        .await;
    assert!(matches!(unknown, Err(StorageError::NotFound(_))));

    // Summaries carry the folder (an opt-out reads as none).
    let page = t
        .store
        .list_conversations(ConversationListQuery {
            view: Some(ViewId::All),
            limit: 200,
            ..ConversationListQuery::default()
        })
        .await
        .unwrap();
    let folder_of = |id: &ConversationId| {
        page.items
            .iter()
            .find(|s| &s.id == id)
            .and_then(|s| s.folder_id.clone())
    };
    assert_eq!(folder_of(&c[0]), Some(skip.clone()));
    assert_eq!(folder_of(&c[5]), None);

    // Counts follow the same definitions.
    let counts = t.store.view_counts().await.unwrap();
    // Unread inbox: c1 and c5 (c0 skipped, c2 snoozed, c3 also in the inbox? no: trash wins).
    let inbox_unread = view(&t, ViewId::Unread).await.len() as u64;
    assert_eq!(counts.unified[&ViewId::Inbox], inbox_unread);
    assert_eq!(counts.unified[&ViewId::Priority], 0);
    assert_eq!(counts.accounts[a.as_str()], inbox_unread);
    assert_eq!(counts.folders.len(), 2);
    assert_eq!(counts.folders[skip.as_str()], 1); // c0 only (c4 is read)
    assert_eq!(counts.folders[keep.as_str()], 1);
    let folders = t.r(|rx| rx.folders().list()).await;
    let s = folders.iter().find(|f| f.id == skip).unwrap();
    assert_eq!((s.total_count, s.unread_count), (2, 1));
    assert_eq!(s.total_count, listed.len() as u64);

    // Turning skip-inbox off puts c0 back.
    let sk = skip.clone();
    t.w(move |tx| {
        tx.folders().update(
            &sk,
            &offtray_storage::repos::folders::FolderPatch {
                skip_inbox: Some(false),
                ..FolderPatch::default()
            },
        )
    })
    .await;
    assert!(view(&t, ViewId::Inbox).await.contains(&c[0]));
    assert!(view(&t, ViewId::Priority).await.contains(&c[0]));

    // Deleting the folder returns its conversations and leaves no opt-out.
    let sk = skip.clone();
    let members = t.w(move |tx| tx.folders().delete(&sk)).await;
    assert_eq!(members.len(), 4);
    let c0 = c[0].clone();
    assert_eq!(t.r(move |rx| rx.folders().membership(&c0)).await, None);
    let counts = t.store.view_counts().await.unwrap();
    assert_eq!(counts.folders.len(), 1);
}

#[tokio::test]
async fn membership_follows_merges_and_cascades() {
    let t = open_test_store().await;
    let f = folder(&t, "F", false).await;
    let g = folder(&t, "G", false).await;
    let (f1, g1) = (f.clone(), g.clone());
    let (keep_folder, took_other, opt_kept, rule_count) = t
        .w(move |tx| {
            let a = labels_account(tx, "alpha");
            let new = |key: &str| -> Result<ConversationId, StorageError> {
                Ok(tx
                    .messages()
                    .upsert(&a, &msg(key).build(), &UpsertOptions::default())?
                    .conversation_id)
            };
            let convs = tx.conversations();
            let fs = tx.folders();
            // Both filed: the survivor keeps its own.
            let (k1, o1) = (new("a1")?, new("a2")?);
            fs.set_folder(&k1, Some(&f1), None)?;
            fs.set_folder(&o1, Some(&g1), None)?;
            convs.merge(&a, &k1, std::slice::from_ref(&o1))?;
            // Survivor opted out, other filed: the membership wins.
            let (k2, o2) = (new("b1")?, new("b2")?);
            fs.set_folder(&k2, None, None)?;
            fs.set_folder(&o2, Some(&g1), None)?;
            convs.merge(&a, &k2, std::slice::from_ref(&o2))?;
            // Survivor in nothing, other opted out: the opt-out survives.
            let (k3, o3) = (new("c1")?, new("c2")?);
            fs.set_folder(&o3, None, None)?;
            convs.merge(&a, &k3, std::slice::from_ref(&o3))?;
            fs.create_rule(&f1, &rule(FolderRuleKind::Domain, "example.com", Some(&a)))?;
            let out = (
                fs.membership(&k1)?,
                fs.membership(&k2)?,
                fs.membership(&k3)?,
            );
            // Account deletion removes its rules and memberships.
            tx.accounts().delete(&a)?;
            let rules = fs.list()?.iter().map(|f| f.rules.len()).sum::<usize>();
            Ok((out.0, out.1, out.2, rules))
        })
        .await;
    assert_eq!(keep_folder, Some(Membership::Folder(f)));
    assert_eq!(took_other, Some(Membership::Folder(g)));
    assert_eq!(opt_kept, Some(Membership::OptedOut));
    assert_eq!(rule_count, 0);
    let raw = t.raw();
    assert_eq!(
        common::count(&raw, "SELECT count(*) FROM conversation_folders"),
        0
    );
}

#[tokio::test]
async fn removing_the_last_message_drops_the_membership() {
    let t = open_test_store().await;
    let f = folder(&t, "F", false).await;
    t.w(move |tx| {
        let a = labels_account(tx, "alpha");
        let r = tx
            .messages()
            .upsert(&a, &msg("x1").build(), &UpsertOptions::default())?;
        tx.folders()
            .set_folder(&r.conversation_id, Some(&f), None)?;
        tx.messages().remove(&a, "x1")?;
        Ok(())
    })
    .await;
    let raw = t.raw();
    assert_eq!(
        common::count(&raw, "SELECT count(*) FROM conversation_folders"),
        0
    );
}

#[tokio::test]
async fn apply_to_existing_files_matching_inbox_conversations_within_the_bound() {
    let t = open_test_store().await;
    let f = folder(&t, "Shop", true).await;
    let taken = folder(&t, "Taken", false).await;
    let n = MAX_APPLY_TO_EXISTING + 3;
    let (f1, t1) = (f.clone(), taken.clone());
    let (a, oldest, opted, kept, archived) = t
        .w(move |tx| {
            let a = labels_account(tx, "alpha");
            let mut first = None;
            for i in 0..n {
                let m = msg(&format!("bulk{i}"))
                    .from(from(&format!("u{i}@deals.shop.example.com")))
                    .build();
                let c = tx
                    .messages()
                    .upsert(&a, &m, &UpsertOptions::default())?
                    .conversation_id;
                first.get_or_insert(c);
            }
            let oldest = first.unwrap();
            // An opt-out, an existing membership and an archived match are untouched.
            let opted = tx
                .messages()
                .upsert(
                    &a,
                    &msg("opt").from(from("x@shop.example.com")).build(),
                    &UpsertOptions::default(),
                )?
                .conversation_id;
            tx.folders().set_folder(&opted, None, None)?;
            let kept = tx
                .messages()
                .upsert(
                    &a,
                    &msg("kept").from(from("x@shop.example.com")).build(),
                    &UpsertOptions::default(),
                )?
                .conversation_id;
            tx.folders().set_folder(&kept, Some(&t1), None)?;
            let archived = tx
                .messages()
                .upsert(
                    &a,
                    &msg("arch")
                        .mailboxes(&[])
                        .from(from("x@shop.example.com"))
                        .build(),
                    &UpsertOptions::default(),
                )?
                .conversation_id;
            Ok((a, oldest, opted, kept, archived))
        })
        .await;
    // The rule is created later, in its own transaction (as the server does).
    let (filed, opted, kept, archived) = t
        .w(move |tx| {
            let created = tx.folders().create_rule(
                &f1,
                &NewFolderRule {
                    kind: FolderRuleKind::Domain,
                    value: "shop.example.com".into(),
                    account_id: Some(a.clone()),
                    apply_to_existing: true,
                },
            )?;
            let fs = tx.folders();
            Ok((
                (created.filed.len(), fs.membership(&oldest)?),
                fs.membership(&opted)?,
                fs.membership(&kept)?,
                fs.membership(&archived)?,
            ))
        })
        .await;
    assert_eq!(filed.0, MAX_APPLY_TO_EXISTING);
    // Newest first: the oldest conversation is beyond the bound.
    assert_eq!(filed.1, None);
    assert_eq!(opted, Some(Membership::OptedOut));
    assert_eq!(kept, Some(Membership::Folder(taken)));
    assert_eq!(archived, None);
}
