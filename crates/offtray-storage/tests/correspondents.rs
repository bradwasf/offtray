//! Correspondents index: maintained on message upsert, prefix suggestions
//! ranked by recency and frequency, the owner's own addresses excluded.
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

use common::{DAY, T0, folders_account, identity, labels_account, msg, open_test_store};
use offtray_contracts::domain::EmailAddress;
use offtray_storage::repos::messages::UpsertOptions;

fn a(addr: &str, name: Option<&str>) -> EmailAddress {
    EmailAddress {
        name: name.map(str::to_owned),
        address: addr.to_owned(),
    }
}

#[tokio::test]
async fn ranks_by_frequency_and_recency_and_excludes_the_owner() {
    let t = open_test_store().await;
    t.w(|tx| {
        let acct = labels_account(tx, "acct");
        tx.accounts()
            .set_identities(&acct, &[identity("owner@example.com")])?;
        let owner = a("owner@example.com", Some("Owner"));
        let up = UpsertOptions::default();
        // Old but frequent: three messages from Anna, 200 days ago.
        for i in 0..3 {
            tx.messages().upsert(
                &acct,
                &msg(&format!("anna{i}"))
                    .from(a("anna.old@example.com", Some("Anna Archive")))
                    .to(vec![owner.clone()])
                    .received(T0 - 200 * DAY)
                    .build(),
                &up,
            )?;
        }
        // Recent: one message from Andy yesterday.
        tx.messages().upsert(
            &acct,
            &msg("andy")
                .from(a("andy@example.org", Some("Andy Recent")))
                .to(vec![owner.clone()])
                .received(T0 - DAY)
                .build(),
            &up,
        )?;
        // The owner wrote to Ann twice (sent mail is a stronger signal); a
        // re-upsert of the same message must not count twice.
        for i in 0..2 {
            let m = msg(&format!("toann{i}"))
                .mailboxes(&["SENT"])
                .from(owner.clone())
                .to(vec![a("Ann@Example.net", Some("Ann Sent"))])
                .cc(vec![a("owner@example.com", None)])
                .received(T0 - 10 * DAY)
                .build();
            tx.messages().upsert(&acct, &m, &up)?;
            tx.messages().upsert(&acct, &m, &up)?;
        }
        // A name-word match: "Bob Anderson".
        tx.messages().upsert(
            &acct,
            &msg("bob")
                .from(a("bob@example.com", Some("Bob Anderson")))
                .received(T0 - 5 * DAY)
                .build(),
            &up,
        )?;
        // Another account.
        let other = folders_account(tx, "other");
        tx.messages().upsert(
            &other,
            &msg("x")
                .from(a("annika@example.com", Some("Annika")))
                .received(T0)
                .build(),
            &up,
        )?;
        Ok(acct)
    })
    .await;
    let ranked = t.r(|rx| rx.correspondents().ranked("an", None, 10)).await;
    let order: Vec<&str> = ranked.iter().map(|c| c.address.as_str()).collect();
    // Ann (sent twice, 10 days) > Annika (today) and Andy (yesterday) > Anna (old) ; Bob via name word.
    assert_eq!(order[0], "Ann@Example.net");
    assert!(order.contains(&"anna.old@example.com"));
    assert!(
        order.iter().position(|x| *x == "andy@example.org")
            < order.iter().position(|x| *x == "anna.old@example.com")
    );
    assert!(
        order.contains(&"bob@example.com"),
        "word prefix of the display name"
    );
    assert!(!order.iter().any(|x| x.starts_with("owner")));
    let ann = &ranked[0];
    assert_eq!((ann.sent_count, ann.received_count), (2, 0));
    assert_eq!(ann.name.as_deref(), Some("Ann Sent"));
    let anna = ranked
        .iter()
        .find(|c| c.address.starts_with("anna.old"))
        .unwrap();
    assert_eq!(anna.received_count, 3);
    // Scoped to one account; case-insensitive; display-name prefix.
    let acct_id = t.r(|rx| Ok(rx.accounts().list()?.remove(0).id)).await;
    let scoped = t
        .r(move |rx| rx.correspondents().suggest("ANDY", Some(&acct_id), 5))
        .await;
    assert_eq!(scoped, vec![a("andy@example.org", Some("Andy Recent"))]);
    let annika = t
        .r(|rx| rx.correspondents().suggest("annik", None, 5))
        .await;
    assert_eq!(annika.len(), 1);
    // LIKE wildcards in the query are literal.
    assert!(
        t.r(|rx| rx.correspondents().suggest("%", None, 5))
            .await
            .is_empty()
    );
    assert!(
        t.r(|rx| rx.correspondents().suggest("_n", None, 5))
            .await
            .is_empty()
    );
    assert!(
        t.r(|rx| rx.correspondents().suggest("   ", None, 5))
            .await
            .is_empty()
    );
}
