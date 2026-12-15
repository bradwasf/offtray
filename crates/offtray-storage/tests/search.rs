//! Search: free text and field filters, flags/placement/dates, hostile input,
//! keyset pagination, both query plans, index maintenance and coverage.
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

use common::{
    DAY, TestStore, addr, at, count, folders_account, labels_account, msg, open_test_store,
};
use offtray_contracts::domain::EmailAddress;
use offtray_contracts::ids::{AccountId, ConversationId, Cursor};
use offtray_contracts::search::{SearchFilter, SearchPlacement};
use offtray_storage::repos::messages::{BodyInput, UpsertOptions};
use offtray_storage::repos::search::{MatchExpression, build_match_expression, quote_fts_term};

const T: i64 = 1_772_323_200_000; // 2026-03-01

struct Fixture {
    t: TestStore,
    a: AccountId,
    b: AccountId,
    ids: HashMap<String, ConversationId>,
}

struct Spec {
    name: &'static str,
    b: bool,
    subject: &'static str,
    body: &'static str,
    from: &'static str,
    to: &'static str,
    mailboxes: &'static [&'static str],
    seen: bool,
    flagged: bool,
    att: bool,
    day: i64,
}

async fn fixture() -> Fixture {
    let t = open_test_store().await;
    let specs = vec![
        Spec {
            name: "invoice",
            b: false,
            subject: "Invoice March",
            body: "Please find the quarterly invoice attached.",
            from: "billing@example.com",
            to: "owner@example.com",
            mailboxes: &["INBOX"],
            seen: false,
            flagged: false,
            att: true,
            day: 1,
        },
        Spec {
            name: "lunch",
            b: false,
            subject: "Lunch on Friday?",
            body: "Café near the office, the usual place.",
            from: "friend@example.org",
            to: "owner@example.com",
            mailboxes: &["INBOX"],
            seen: true,
            flagged: true,
            att: false,
            day: 2,
        },
        Spec {
            name: "trashinv",
            b: false,
            subject: "Old invoice",
            body: "An invoice that was thrown away.",
            from: "billing@example.com",
            to: "owner@example.com",
            mailboxes: &["TRASH"],
            seen: false,
            flagged: false,
            att: false,
            day: 3,
        },
        Spec {
            name: "report",
            b: true,
            subject: "Quarterly report",
            body: "Numbers for the quarter, invoice totals included.",
            from: "finance@example.net",
            to: "team@example.org",
            mailboxes: &["Archive"],
            seen: true,
            flagged: false,
            att: false,
            day: 4,
        },
        Spec {
            name: "hostile",
            b: true,
            subject: "Weird \"quoted\" NEAR(subject) * : -- DROP TABLE messages;",
            body: "contains a colon: and a star * and NEAR( things",
            from: "odd@example.net",
            to: "team@example.org",
            mailboxes: &["INBOX"],
            seen: false,
            flagged: false,
            att: false,
            day: 5,
        },
    ];
    let (a, b, ids) = t
        .w(move |tx| {
            let a = labels_account(tx, "alpha");
            let b = folders_account(tx, "beta");
            let mut ids = HashMap::new();
            for s in specs {
                let acct = if s.b { &b } else { &a };
                let local = s.from.split('@').next().unwrap();
                let m = msg(s.name)
                    .mailboxes(s.mailboxes)
                    .seen(s.seen)
                    .flagged(s.flagged)
                    .has_att(s.att)
                    .received(T + s.day * DAY)
                    .subject(s.subject)
                    .from(EmailAddress {
                        name: Some(local.to_owned()),
                        address: s.from.to_owned(),
                    })
                    .to(vec![EmailAddress {
                        name: None,
                        address: s.to.to_owned(),
                    }])
                    .build();
                let r = tx.messages().upsert(acct, &m, &UpsertOptions::default())?;
                tx.messages().put_body(
                    &r.message_id,
                    &BodyInput {
                        text: Some(s.body.to_owned()),
                        ..BodyInput::default()
                    },
                    None,
                )?;
                ids.insert(s.name.to_owned(), r.conversation_id);
            }
            Ok((a, b, ids))
        })
        .await;
    Fixture { t, a, b, ids }
}

impl Fixture {
    async fn names(&self, filter: SearchFilter, account: Option<&AccountId>) -> Vec<String> {
        let rev: HashMap<ConversationId, String> = self
            .ids
            .iter()
            .map(|(k, v)| (v.clone(), k.clone()))
            .collect();
        let acct = account.cloned();
        let page = self
            .t
            .r(move |rx| rx.search().search(&filter, acct.as_ref(), None, 50))
            .await;
        let mut out: Vec<String> = page
            .items
            .into_iter()
            .map(|i| rev.get(&i.id).cloned().unwrap_or_else(|| i.id.to_string()))
            .collect();
        out.sort();
        out
    }
}

fn text(t: &[&str]) -> SearchFilter {
    SearchFilter {
        text: t.iter().map(|s| (*s).to_owned()).collect(),
        ..SearchFilter::default()
    }
}

fn v(list: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
    v.sort();
    v
}

#[tokio::test]
async fn free_text_matches_subject_sender_recipients_and_body_excluding_trash_and_junk() {
    let f = fixture().await;
    assert_eq!(
        f.names(text(&["invoice"]), None).await,
        v(&["invoice", "report"])
    );
    assert_eq!(
        f.names(
            SearchFilter {
                placement: Some(SearchPlacement::Trash),
                ..text(&["invoice"])
            },
            None
        )
        .await,
        v(&["trashinv"])
    );
    assert_eq!(
        f.names(text(&["quarterly", "invoice"]), None).await,
        v(&["invoice", "report"])
    );
    assert_eq!(
        f.names(text(&["quarterly", "attached"]), None).await,
        v(&["invoice"])
    );
    assert_eq!(f.names(text(&["cafe"]), None).await, v(&["lunch"])); // diacritics folded
    assert_eq!(f.names(text(&["usual place"]), None).await, v(&["lunch"])); // phrase
    assert_eq!(
        f.names(text(&["place usual"]), None).await,
        Vec::<String>::new()
    ); // order matters
    assert_eq!(f.names(text(&["friend"]), None).await, v(&["lunch"])); // sender
    assert_eq!(
        f.names(text(&["team"]), None).await,
        v(&["hostile", "report"])
    ); // recipients
}

#[tokio::test]
async fn field_filters_each_entry_must_match() {
    let f = fixture().await;
    let field = |from: &[&str], to: &[&str], subject: &[&str]| SearchFilter {
        from: from.iter().map(|s| (*s).to_owned()).collect(),
        to: to.iter().map(|s| (*s).to_owned()).collect(),
        subject: subject.iter().map(|s| (*s).to_owned()).collect(),
        ..SearchFilter::default()
    };
    assert_eq!(
        f.names(field(&["billing@example.com"], &[], &[]), None)
            .await,
        v(&["invoice"])
    );
    assert_eq!(
        f.names(
            SearchFilter {
                placement: Some(SearchPlacement::Trash),
                ..field(&["billing"], &[], &[])
            },
            None
        )
        .await,
        v(&["trashinv"])
    );
    assert_eq!(
        f.names(field(&[], &["team@example.org"], &[]), None).await,
        v(&["hostile", "report"])
    );
    assert_eq!(
        f.names(field(&[], &[], &["quarterly"]), None).await,
        v(&["report"])
    );
    assert_eq!(
        f.names(field(&[], &[], &["quarterly", "report"]), None)
            .await,
        v(&["report"])
    );
    assert!(
        f.names(field(&[], &[], &["quarterly", "march"]), None)
            .await
            .is_empty()
    );
    assert_eq!(
        f.names(field(&[], &[], &["invoice"]), None).await,
        v(&["invoice"])
    );
    assert!(
        f.names(
            SearchFilter {
                text: vec!["invoice".into()],
                ..field(&["friend"], &[], &[])
            },
            None
        )
        .await
        .is_empty()
    );
}

#[tokio::test]
async fn flag_placement_and_date_filters() {
    let f = fixture().await;
    let base = SearchFilter::default;
    assert_eq!(
        f.names(
            SearchFilter {
                has_attachment: Some(true),
                ..base()
            },
            None
        )
        .await,
        v(&["invoice"])
    );
    assert_eq!(
        f.names(
            SearchFilter {
                unread: Some(true),
                ..base()
            },
            None
        )
        .await,
        v(&["hostile", "invoice"])
    );
    assert_eq!(
        f.names(
            SearchFilter {
                unread: Some(false),
                ..base()
            },
            None
        )
        .await,
        v(&["lunch", "report"])
    );
    assert_eq!(
        f.names(
            SearchFilter {
                starred: Some(true),
                ..base()
            },
            None
        )
        .await,
        v(&["lunch"])
    );
    assert_eq!(
        f.names(
            SearchFilter {
                placement: Some(SearchPlacement::Archive),
                ..base()
            },
            None
        )
        .await,
        v(&["report"])
    );
    assert_eq!(
        f.names(
            SearchFilter {
                after: Some(at(T + 2 * DAY)),
                before: Some(at(T + 5 * DAY)),
                ..base()
            },
            None
        )
        .await,
        v(&["lunch", "report"])
    );
    assert_eq!(
        f.names(text(&["invoice"]), Some(&f.b)).await,
        v(&["report"])
    );
    assert_eq!(
        f.names(text(&["invoice"]), Some(&f.a)).await,
        v(&["invoice"])
    );
}

#[tokio::test]
async fn hostile_terms_are_quoted_never_interpreted() {
    let f = fixture().await;
    let long = "a".repeat(5000);
    let hostile = [
        "\"",
        "\"\"",
        "*",
        ":",
        "NEAR(",
        "NEAR(a b)",
        "subject:",
        "body : x",
        "a OR b",
        "NOT invoice",
        "-invoice",
        "(",
        ")",
        "^",
        "'; DROP TABLE messages; --",
        "\" OR 1=1 --",
        "{subject}: x",
        "x\"*",
        "\u{0}",
        "\u{7}\u{1b}[31m",
        "\u{202e}evil",
        "% _ \\",
        long.as_str(),
    ];
    for h in hostile {
        for field in 0..4 {
            let mut fl = SearchFilter::default();
            let term = vec![h.to_owned()];
            match field {
                0 => fl.text = term,
                1 => fl.from = term,
                2 => fl.to = term,
                _ => fl.subject = term,
            }
            let r =
                f.t.store
                    .read(move |rx| rx.search().search(&fl, None, None, 10))
                    .await;
            assert!(r.is_ok(), "{h:?} in field {field}: {r:?}");
        }
    }
    assert_eq!(
        f.names(text(&["NEAR("]), None).await,
        v(&["hostile", "lunch"])
    ); // the word "near"
    assert_eq!(
        f.names(text(&["NEAR(subject)"]), None).await,
        v(&["hostile"])
    );
    assert_eq!(f.names(text(&["\"quoted\""]), None).await, v(&["hostile"]));
    assert!(f.names(text(&["a OR b"]), None).await.is_empty()); // a phrase, not an OR query
    assert!(f.names(text(&["NOT invoice"]), None).await.is_empty());
    assert_eq!(
        f.names(text(&["DROP TABLE messages"]), None).await,
        v(&["hostile"])
    );
    assert_eq!(f.names(text(&["*"]), None).await.len(), 4); // punctuation-only free text is ignored
    assert!(
        f.names(
            SearchFilter {
                from: vec!["*".into()],
                ..SearchFilter::default()
            },
            None
        )
        .await
        .is_empty()
    );
    // 33 terms: the cap keeps the query bounded.
    let many: Vec<String> = (0..40).map(|i| format!("w{i}")).collect();
    assert!(
        f.names(
            SearchFilter {
                text: many,
                ..SearchFilter::default()
            },
            None
        )
        .await
        .is_empty()
    );
    // The database is intact.
    assert_eq!(count(&f.t.raw(), "SELECT count(*) FROM messages"), 5);
}

#[test]
fn quotes_terms_exactly() {
    assert_eq!(
        quote_fts_term("he said \"hi\"").as_deref(),
        Some("\"he said \"\"hi\"\"\"")
    );
    assert_eq!(quote_fts_term("***"), None);
    assert_eq!(quote_fts_term("a\u{0}b").as_deref(), Some("\"a b\""));
    assert_eq!(
        build_match_expression(&SearchFilter {
            text: vec!["a".into()],
            from: vec!["b".into()],
            to: vec!["c".into()],
            subject: vec!["d".into()],
            ..SearchFilter::default()
        }),
        MatchExpression::Match(
            "\"a\" AND sender : \"b\" AND recipients : \"c\" AND subject : \"d\"".into()
        )
    );
    assert_eq!(
        build_match_expression(&SearchFilter::default()),
        MatchExpression::None
    );
    assert_eq!(
        build_match_expression(&SearchFilter {
            subject: vec!["--".into()],
            ..SearchFilter::default()
        }),
        MatchExpression::Impossible
    );
}

async fn collect_all(
    t: &TestStore,
    filter: SearchFilter,
    limit: u32,
) -> (Vec<ConversationId>, usize) {
    let mut out = Vec::new();
    let mut cursor: Option<Cursor> = None;
    let mut pages = 0;
    loop {
        let (fl, c) = (filter.clone(), cursor.clone());
        let page = t
            .r(move |rx| rx.search().search(&fl, None, c.as_ref(), limit))
            .await;
        pages += 1;
        out.extend(page.items.into_iter().map(|i| i.id));
        match page.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    (out, pages)
}

#[tokio::test]
async fn paginates_with_a_keyset_cursor() {
    let t = open_test_store().await;
    t.w(|tx| {
        let a = labels_account(tx, "a");
        for i in 0..45 {
            let r = tx.messages().upsert(
                &a,
                &msg(&format!("p{i}")).received(T + i * 1000).build(),
                &UpsertOptions::default(),
            )?;
            tx.messages().put_body(
                &r.message_id,
                &BodyInput {
                    text: Some(format!("common term {i}")),
                    ..BodyInput::default()
                },
                None,
            )?;
        }
        Ok(())
    })
    .await;
    let (ids, pages) = collect_all(&t, text(&["common"]), 20).await;
    assert_eq!(pages, 3);
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 45);
    let bad = t
        .store
        .read(|rx| {
            rx.search().search(
                &text(&["common"]),
                None,
                Some(&Cursor::new("1.x.y").unwrap()),
                10,
            )
        })
        .await;
    assert!(matches!(
        bad,
        Err(offtray_storage::StorageError::InvalidCursor)
    ));
}

#[tokio::test]
async fn broad_search_preserves_order_across_bounded_and_full_walks() {
    let t = open_test_store().await;
    let (expected, expected_unread) = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            let mut expected = HashSet::new();
            let mut unread = HashSet::new();
            // Interleave arrivals so rowids cannot stand in for message dates.
            // The middle thread exceeds the bounded plan's 1,024-message limit.
            for arrival in 0..2400i64 {
                let i = (arrival * 997) % 2400;
                let thread = if (600..1800).contains(&i) { 200 } else { i / 3 };
                let in_trash = i % 10 == 0;
                let is_unread = i % 3 == 0;
                let m = msg(&format!("bulk{i}"))
                    .thread(&format!("bulk-{thread}"))
                    .mailboxes(if in_trash { &["TRASH"] } else { &["INBOX"] })
                    .seen(!is_unread)
                    .flagged(i == 1 || i == 2399)
                    .received(T + i * 1000)
                    .build();
                let r = tx.messages().upsert(&a, &m, &UpsertOptions::default())?;
                tx.messages().put_body(
                    &r.message_id,
                    &BodyInput {
                        text: Some(format!("bulkword item{i}")),
                        ..BodyInput::default()
                    },
                    None,
                )?;
                if !in_trash {
                    expected.insert(r.conversation_id.clone());
                    if is_unread {
                        unread.insert(r.conversation_id);
                    }
                }
            }
            Ok((expected, unread))
        })
        .await;
    // Compare every page to a filter-only walk in the same mailbox.
    let (all, _) = collect_all(&t, text(&["bulkword"]), 50).await;
    let (ordered, _) = collect_all(&t, SearchFilter::default(), 50).await;
    assert_eq!(all, ordered);
    assert_eq!(all.len(), all.iter().collect::<HashSet<_>>().len());
    assert_eq!(all.iter().cloned().collect::<HashSet<_>>(), expected);
    let (u, _) = collect_all(
        &t,
        SearchFilter {
            unread: Some(true),
            ..text(&["bulkword"])
        },
        100,
    )
    .await;
    assert_eq!(u.into_iter().collect::<HashSet<_>>(), expected_unread);
    // The newest window has exactly one matching conversation. With a
    // limit of one, the older hit must still produce a next-page cursor.
    let (sparse, pages) = collect_all(
        &t,
        SearchFilter {
            starred: Some(true),
            ..text(&["bulkword"])
        },
        1,
    )
    .await;
    assert_eq!(pages, 2);
    assert_eq!(sparse, [all[0].clone(), all[all.len() - 1].clone()]);
    // A rare term in the same store takes the collecting plan.
    let (rare, _) = collect_all(&t, text(&["item7"]), 100).await;
    assert_eq!(rare.len(), 1);
    // A filter-only search walks too.
    let (flt, _) = collect_all(
        &t,
        SearchFilter {
            unread: Some(true),
            ..SearchFilter::default()
        },
        100,
    )
    .await;
    assert_eq!(flt.into_iter().collect::<HashSet<_>>(), expected_unread);
}

#[tokio::test]
async fn stays_in_sync_with_bodies_and_removals_reports_coverage_and_rebuilds() {
    let f = fixture().await;
    let a = f.a.clone();
    f.t.w(move |tx| {
        let id = tx.messages().id_by_key(&a, "lunch")?.unwrap();
        tx.messages().put_body(
            &id,
            &BodyInput {
                text: Some("Changed plans: dinner instead".into()),
                ..BodyInput::default()
            },
            None,
        )
    })
    .await;
    assert!(f.names(text(&["cafe"]), None).await.is_empty());
    assert_eq!(f.names(text(&["dinner"]), None).await, v(&["lunch"]));
    let a = f.a.clone();
    f.t.w(move |tx| {
        let id = tx.messages().id_by_key(&a, "lunch")?.unwrap();
        tx.messages().delete_body(&id, None)
    })
    .await;
    assert!(f.names(text(&["dinner"]), None).await.is_empty());
    assert_eq!(f.names(text(&["lunch"]), None).await, v(&["lunch"])); // still found by subject
    let a = f.a.clone();
    f.t.w(move |tx| tx.messages().remove(&a, "invoice")).await;
    assert!(
        f.names(text(&["quarterly", "attached"]), None)
            .await
            .is_empty()
    );
    let cov = f.t.r(|rx| rx.search().coverage(None)).await;
    assert_eq!(
        (cov.message_count, cov.bodies_indexed, cov.complete),
        (4, 3, false)
    );
    assert_eq!(cov.oldest_indexed_at, Some(at(T + 2 * DAY)));
    let contract: offtray_contracts::api::SearchCoverage = cov.into();
    assert!(!contract.complete);
    assert_eq!(f.t.store.rebuild_search_index(2).await.unwrap(), 4);
    assert_eq!(f.names(text(&["invoice"]), None).await, v(&["report"]));
    assert_eq!(
        f.names(
            SearchFilter {
                placement: Some(SearchPlacement::Trash),
                ..text(&["invoice"])
            },
            None
        )
        .await,
        v(&["trashinv"])
    );
    let _ = addr("x", None);
}
