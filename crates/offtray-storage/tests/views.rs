//! Placement precedence, every unified view, account isolation, scoped
//! lookups, filters, summaries and counts.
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

use std::collections::HashMap;

use common::{HOUR, TestStore, at, folders_account, labels_account, mailbox, msg, open_test_store};
use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::domain::{MailboxKind, MailboxRole, Priority};
use offtray_contracts::ids::{AccountId, ConversationId};
use offtray_storage::repos::messages::UpsertOptions;
use offtray_storage::{Placement, StorageError, placement_for_roles};

#[test]
fn placement_precedence() {
    use MailboxRole::{All, Archive, Drafts, Important, Inbox, Junk, Sent, Starred, Trash};
    let cases: Vec<(Vec<Option<MailboxRole>>, Placement)> = vec![
        (
            vec![
                Some(Trash),
                Some(Inbox),
                Some(Junk),
                Some(Drafts),
                Some(Sent),
            ],
            Placement::Trash,
        ),
        (vec![Some(Junk), Some(Inbox), Some(Drafts)], Placement::Junk),
        (
            vec![Some(Drafts), Some(Inbox), Some(Sent)],
            Placement::Drafts,
        ),
        (
            vec![Some(Inbox), Some(Sent), Some(Archive)],
            Placement::Inbox,
        ),
        (vec![Some(Sent), Some(Archive)], Placement::Sent),
        (vec![Some(Archive)], Placement::Archive),
        (vec![None], Placement::Archive),
        (
            vec![Some(All), Some(Starred), Some(Important)],
            Placement::Archive,
        ),
        (vec![], Placement::Archive),
    ];
    for (roles, expected) in cases {
        assert_eq!(placement_for_roles(roles.clone()), expected, "{roles:?}");
    }
}

struct World {
    t: TestStore,
    a: AccountId,
    b: AccountId,
    c: HashMap<String, ConversationId>,
}

async fn world() -> World {
    let t = open_test_store().await;
    let now = t.clock.ms();
    let (a, b, c) = t
        .w(move |tx| {
            let a = labels_account(tx, "alpha");
            let b = folders_account(tx, "beta");
            let mut c = HashMap::new();
            let mut one =
                |name: &str, acct: &AccountId, boxes: &[&str], seen: bool, flagged: bool| {
                    let m = msg(name)
                        .mailboxes(boxes)
                        .seen(seen)
                        .flagged(flagged)
                        .build();
                    let r = tx
                        .messages()
                        .upsert(acct, &m, &UpsertOptions::default())
                        .unwrap();
                    c.insert(name.to_owned(), r.conversation_id);
                };
            one("A1", &a, &["INBOX"], false, false);
            one("A2", &a, &[], true, false);
            one("A3", &a, &["INBOX", "TRASH"], false, false);
            one("A4", &a, &["JUNK"], false, false);
            one("A5", &a, &["SENT"], true, false);
            one("A6", &a, &["DRAFTS"], true, false);
            one("A7", &a, &["INBOX"], false, false);
            one("A8", &a, &["INBOX"], false, false);
            one("A9", &a, &["TRASH"], true, false);
            one("A10", &a, &["Label_work"], true, false);
            one("A11", &a, &["INBOX", "STARRED"], true, true);
            one("B1", &b, &["INBOX"], false, false);
            one("B2", &b, &["Archive"], false, false);
            one("B3", &b, &["Projects"], true, false);
            one("B4", &b, &["Junk"], true, false);
            tx.conversations()
                .set_priority(&c["A7"], Priority::High, None)?;
            tx.snoozes()
                .snooze(&c["A8"], at(now + HOUR), "Europe/Berlin", None)?;
            tx.conversations().set_pinned(&c["A9"], true, None)?;
            tx.conversations().set_pinned(&c["A10"], true, None)?;
            Ok((a, b, c))
        })
        .await;
    World { t, a, b, c }
}

impl World {
    fn names(&self, ids: impl IntoIterator<Item = ConversationId>) -> Vec<String> {
        let rev: HashMap<&ConversationId, &String> = self.c.iter().map(|(k, v)| (v, k)).collect();
        let mut out: Vec<String> = ids.into_iter().map(|id| rev[&id].clone()).collect();
        out.sort();
        out
    }

    async fn list(&self, q: ConversationListQuery) -> Vec<String> {
        let page = self.t.store.list_conversations(q).await.unwrap();
        self.names(page.items.into_iter().map(|i| i.id))
    }

    async fn check_counts_against_lists(&self) {
        let counts = self.t.store.view_counts().await.unwrap();
        for (&view, &total) in &counts.unified {
            let page = self
                .t
                .store
                .list_conversations(ConversationListQuery {
                    view: Some(view),
                    unread: Some(true),
                    limit: 200,
                    ..ConversationListQuery::default()
                })
                .await
                .unwrap();
            assert!(page.next_cursor.is_none());
            assert_eq!(page.items.len() as u64, total, "{view:?}");
        }
        for account in [&self.a, &self.b] {
            let unread = self.view(ViewId::Unread, Some(account)).await;
            assert_eq!(unread.len() as u64, counts.accounts[account.as_str()]);
        }
    }

    async fn view(&self, v: ViewId, account: Option<&AccountId>) -> Vec<String> {
        self.list(ConversationListQuery {
            view: Some(v),
            account_id: account.cloned(),
            limit: 200,
            ..ConversationListQuery::default()
        })
        .await
    }
}

fn sorted(v: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = v.iter().map(|s| (*s).to_owned()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn each_unified_view_matches_its_definition() {
    let w = world().await;
    assert_eq!(
        w.view(ViewId::Inbox, None).await,
        sorted(&["A1", "A11", "A7", "B1"])
    );
    assert_eq!(
        w.view(ViewId::Unread, None).await,
        sorted(&["A1", "A7", "B1"])
    );
    assert_eq!(w.view(ViewId::Priority, None).await, sorted(&["A7"]));
    assert_eq!(w.view(ViewId::Pinned, None).await, sorted(&["A10"]));
    assert_eq!(w.view(ViewId::Snoozed, None).await, sorted(&["A8"]));
    assert_eq!(
        w.view(ViewId::Done, None).await,
        sorted(&["A10", "A2", "B2", "B3"])
    );
    assert_eq!(w.view(ViewId::Sent, None).await, sorted(&["A5"]));
    assert_eq!(w.view(ViewId::Drafts, None).await, sorted(&["A6"]));
    assert_eq!(w.view(ViewId::Trash, None).await, sorted(&["A3", "A9"]));
    assert_eq!(w.view(ViewId::Junk, None).await, sorted(&["A4", "B4"]));
    assert_eq!(
        w.view(ViewId::All, None).await,
        sorted(&[
            "A1", "A10", "A11", "A2", "A5", "A6", "A7", "A8", "B1", "B2", "B3"
        ])
    );
    let scheduled =
        w.t.store
            .list_conversations(ConversationListQuery {
                view: Some(ViewId::Scheduled),
                ..ConversationListQuery::default()
            })
            .await
            .unwrap();
    assert!(scheduled.items.is_empty() && scheduled.next_cursor.is_none());
}

#[tokio::test]
async fn narrowing_by_account_never_leaks_the_other_account() {
    let w = world().await;
    assert_eq!(w.view(ViewId::Inbox, Some(&w.b)).await, sorted(&["B1"]));
    assert_eq!(w.view(ViewId::Junk, Some(&w.a)).await, sorted(&["A4"]));
    assert_eq!(
        w.view(ViewId::All, Some(&w.b)).await,
        sorted(&["B1", "B2", "B3"])
    );
    for v in ViewId::ALL {
        let page =
            w.t.store
                .list_conversations(ConversationListQuery {
                    view: Some(v),
                    account_id: Some(w.a.clone()),
                    limit: 200,
                    ..ConversationListQuery::default()
                })
                .await
                .unwrap();
        assert!(page.items.iter().all(|i| i.account_id == w.a), "{v:?}");
    }
}

#[tokio::test]
async fn a_snooze_hides_from_inbox_until_due_even_before_the_waker_runs() {
    let w = world().await;
    assert!(!w.view(ViewId::Inbox, None).await.contains(&"A8".to_owned()));
    w.check_counts_against_lists().await;
    w.t.clock.advance(HOUR);
    w.check_counts_against_lists().await;
    assert!(w.view(ViewId::Inbox, None).await.contains(&"A8".to_owned()));
    assert!(w.view(ViewId::Snoozed, None).await.is_empty());
}

#[tokio::test]
async fn lists_a_mailbox_and_scoped_lookups_reject_other_accounts() {
    let w = world().await;
    let (a, b) = (w.a.clone(), w.b.clone());
    let projects =
        w.t.r(move |rx| rx.mailboxes().id_by_key(&b, "Projects"))
            .await
            .unwrap();
    assert_eq!(
        w.list(ConversationListQuery {
            mailbox_id: Some(projects.clone()),
            ..ConversationListQuery::default()
        })
        .await,
        sorted(&["B3"])
    );
    let err =
        w.t.store
            .list_conversations(ConversationListQuery {
                mailbox_id: Some(projects.clone()),
                account_id: Some(a.clone()),
                ..ConversationListQuery::default()
            })
            .await
            .unwrap_err();
    assert!(matches!(err, StorageError::NotFound("mailbox")));
    let b1 = w.c["B1"].clone();
    let (a2, b2, b1c, pj) = (a.clone(), w.b.clone(), b1.clone(), projects.clone());
    w.t.r(move |rx| {
        assert!(rx.conversations().get(&b1c, Some(&a2))?.is_none());
        assert!(rx.conversations().detail(&b1c, Some(&a2))?.is_none());
        assert_eq!(
            rx.conversations().get(&b1c, Some(&b2))?.unwrap().account_id,
            b2
        );
        let mid = rx.messages().id_by_key(&b2, "B1")?.unwrap();
        assert!(rx.messages().get(&mid, Some(&a2))?.is_none());
        assert!(rx.messages().body(&mid, Some(&a2))?.is_none());
        assert!(rx.messages().key_of(&mid, Some(&a2))?.is_none());
        assert!(rx.mailboxes().get(&pj, Some(&a2))?.is_none());
        assert!(rx.mailboxes().key_of(&pj, Some(&a2))?.is_none());
        Ok(())
    })
    .await;
    let a3 = a.clone();
    let pin =
        w.t.store
            .transaction(move |tx| tx.conversations().set_pinned(&b1, true, Some(&a3)))
            .await;
    assert!(matches!(pin, Err(StorageError::NotFound("conversation"))));
    let neither =
        w.t.store
            .list_conversations(ConversationListQuery::default())
            .await;
    assert!(matches!(neither, Err(StorageError::Validation(_))));
}

#[tokio::test]
async fn applies_list_filters() {
    let w = world().await;
    let q = |v: ViewId| ConversationListQuery {
        view: Some(v),
        limit: 200,
        ..ConversationListQuery::default()
    };
    assert_eq!(
        w.list(ConversationListQuery {
            starred: Some(true),
            ..q(ViewId::All)
        })
        .await,
        sorted(&["A11"])
    );
    assert_eq!(
        w.list(ConversationListQuery {
            unread: Some(false),
            ..q(ViewId::Inbox)
        })
        .await,
        sorted(&["A11"])
    );
    assert_eq!(
        w.list(ConversationListQuery {
            priority: Some(Priority::High),
            ..q(ViewId::All)
        })
        .await,
        sorted(&["A7"])
    );
    // after/before filter last_message_at (inclusive/exclusive).
    let all = w.t.store.list_conversations(q(ViewId::All)).await.unwrap();
    let newest = all.items[0].last_message_at;
    let only_newest = w
        .list(ConversationListQuery {
            after: Some(newest),
            ..q(ViewId::All)
        })
        .await;
    assert_eq!(only_newest.len(), 1);
    let older = w
        .list(ConversationListQuery {
            before: Some(newest),
            ..q(ViewId::All)
        })
        .await;
    assert_eq!(older.len(), all.items.len() - 1);
}

#[tokio::test]
async fn summaries_map_onto_the_contracts_and_counts_match() {
    let w = world().await;
    let (a11, a8, now) = (w.c["A11"].clone(), w.c["A8"].clone(), w.t.clock.ms());
    let (s, snoozed) =
        w.t.r(move |rx| {
            Ok((
                rx.conversations().get(&a11, None)?.unwrap(),
                rx.conversations().get(&a8, None)?.unwrap(),
            ))
        })
        .await;
    assert_eq!(s.account_id, w.a);
    assert_eq!((s.message_count, s.unread_count, s.draft_count), (1, 0, 0));
    assert!(s.starred && !s.pinned && !s.pending && !s.failed);
    assert_eq!(s.priority, Priority::Normal);
    assert_eq!(s.snoozed_until, None);
    assert_eq!(s.roles, vec![MailboxRole::Inbox, MailboxRole::Starred]);
    assert_eq!(s.mailbox_ids.len(), 2);
    assert_eq!(snoozed.snoozed_until, Some(at(now + HOUR)));
    let counts = w.t.store.view_counts().await.unwrap();
    let u = |v: ViewId| counts.unified[&v];
    assert_eq!(u(ViewId::Inbox), 3); // A1, A7, B1 (A8 snoozed, A11 read)
    assert_eq!(u(ViewId::Unread), 3);
    assert_eq!(u(ViewId::Priority), 1);
    assert_eq!(u(ViewId::Snoozed), 1);
    assert_eq!(u(ViewId::Junk), 1); // A4 (B4 is read)
    assert_eq!(u(ViewId::Trash), 1);
    assert_eq!(u(ViewId::Done), 1); // B2
    assert_eq!(u(ViewId::Scheduled), 0);
    assert_eq!(counts.accounts[w.a.as_str()], 2);
    assert_eq!(counts.accounts[w.b.as_str()], 1);
    assert_eq!(counts.totals[&ViewId::Pinned], 1); // A10 (A9 is only in trash)
    assert_eq!(counts.totals[&ViewId::Snoozed], 1);
    assert_eq!(counts.totals[&ViewId::Drafts], 1); // A6
    assert_eq!(counts.totals[&ViewId::Scheduled], 0);
}

#[tokio::test]
async fn recomputes_placement_and_aggregates_when_membership_and_flags_change() {
    let w = world().await;
    let a = w.a.clone();
    w.t.w(move |tx| {
        tx.messages()
            .apply_mailbox_delta(&a, "A1", &[], &["INBOX".to_owned()])
    })
    .await;
    assert!(!w.view(ViewId::Inbox, None).await.contains(&"A1".to_owned()));
    assert!(w.view(ViewId::Done, None).await.contains(&"A1".to_owned()));
    w.check_counts_against_lists().await;
    let archived = w.c["A1"].clone();
    let wake = at(w.t.clock.ms() + HOUR);
    w.t.w(move |tx| {
        tx.conversations().set_pinned(&archived, true, None)?;
        tx.snoozes().snooze(&archived, wake, "UTC", None)
    })
    .await;
    w.check_counts_against_lists().await;
    let a = w.a.clone();
    w.t.w(move |tx| {
        tx.messages()
            .apply_mailbox_delta(&a, "A1", &["TRASH".to_owned()], &[])
    })
    .await;
    assert!(w.view(ViewId::Trash, None).await.contains(&"A1".to_owned()));
    assert!(!w.view(ViewId::All, None).await.contains(&"A1".to_owned()));
    w.check_counts_against_lists().await;
    let (a, a1) = (w.a.clone(), w.c["A1"].clone());
    let (s, inbox) =
        w.t.w(move |tx| {
            tx.messages().set_flags(
                &a,
                "A1",
                offtray_contracts::provider::ProviderMessageFlags {
                    seen: true,
                    flagged: true,
                    answered: false,
                    draft: false,
                },
            )?;
            let inbox_id = tx.mailboxes().id_by_key(&a, "INBOX")?.unwrap();
            Ok((
                tx.conversations().get(&a1, None)?.unwrap(),
                tx.mailboxes().get(&inbox_id, None)?.unwrap(),
            ))
        })
        .await;
    // Aggregates read inside the transaction are recomputed only at commit.
    let _ = s;
    let a1 = w.c["A1"].clone();
    let s =
        w.t.r(move |rx| rx.conversations().get(&a1, None))
            .await
            .unwrap();
    assert_eq!(s.unread_count, 0);
    assert!(s.starred);
    w.check_counts_against_lists().await;
    // Mailbox counters follow membership and unread state (triggers).
    assert_eq!(inbox.total_count, 4); // A3, A7, A8, A11
    assert_eq!(inbox.unread_count, 3); // A3, A7, A8
}

#[tokio::test]
async fn a_mailbox_role_change_re_places_its_messages() {
    let w = world().await;
    let b = w.b.clone();
    w.t.w(move |tx| {
        tx.mailboxes().upsert(
            &b,
            &mailbox("Projects", MailboxKind::Folder, Some(MailboxRole::Junk)),
        )
    })
    .await;
    assert_eq!(
        w.view(ViewId::Junk, Some(&w.b)).await,
        sorted(&["B3", "B4"])
    );
}
