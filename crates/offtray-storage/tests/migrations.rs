//! Forward-only migrations: a synthetic version-1 database is migrated to
//! head (with backfills), newer databases are refused, a failing migration
//! rolls back completely.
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

use common::{T0, TestClock, count, msg, options, random_key, raw_conn};
use offtray_contracts::ids::AccountId;
use offtray_contracts::search::SearchFilter;
use offtray_storage::repos::messages::UpsertOptions;
use offtray_storage::{MIGRATIONS, SCHEMA_VERSION, StorageError, Store};

#[test]
fn migrations_are_numbered_from_one_without_gaps() {
    for (i, m) in MIGRATIONS.iter().enumerate() {
        assert_eq!(m.version, i64::try_from(i).unwrap() + 1);
    }
    assert_eq!(SCHEMA_VERSION, i64::try_from(MIGRATIONS.len()).unwrap());
}

/// Synthetic version-1 content written with plain SQL (the v1 schema has no
/// repositories of its own any more).
const V1_DATA: &str = r#"
INSERT INTO accounts (id, provider, display_name, email_address, capabilities_json, created_at, updated_at)
  VALUES ('ACCT1', 'mock', 'Legacy', 'owner@example.com',
  '{"mailboxModel":"folders","nativeThreads":false,"archive":true,"trash":true,"spam":true,"move":true,"copy":false,"star":true,"serverDrafts":false,"serverSearch":false,"push":false,"automaticSentCopy":false,"createMailbox":false,"sendAs":false,"incrementalSync":"none"}',
  1, 1);
INSERT INTO sync_cursors (account_id, cursor, updated_at) VALUES ('ACCT1', 'cursor-v1', 1);
INSERT INTO identities (id, account_id, provider_key, name, address, is_default, provider_confirmed)
  VALUES ('IDENT1', 'ACCT1', 'me', 'Owner', 'owner@example.com', 1, 1);
INSERT INTO mailboxes (id, account_id, provider_key, kind, role, name)
  VALUES ('MBX1', 'ACCT1', 'INBOX', 'folder', 'inbox', 'Inbox'),
         ('MBX2', 'ACCT1', 'Sent', 'folder', 'sent', 'Sent');
INSERT INTO conversations (id, account_id, subject, created_at, updated_at) VALUES ('CONV1', 'ACCT1', '', 1, 1);
INSERT INTO messages (id, account_id, conversation_id, provider_key, rfc_message_id, in_reply_to,
    references_json, subject, from_json, to_json, received_at, placement, created_at, updated_at)
  VALUES ('MSG1', 'ACCT1', 'CONV1', 'INBOX:1:1', '<grandchild@example.com>', '<child@example.com>',
    '["<root@example.com>","<child@example.com>"]', 'kept across migration',
    '{"name":"Ada Example","address":"ada@example.com"}', '[{"name":"Owner","address":"owner@example.com"}]',
    1700000000000, 'inbox', 1, 1),
         ('MSG2', 'ACCT1', 'CONV1', 'Sent:1:1', '<reply@example.com>', '<grandchild@example.com>',
    '[]', 'Re: kept', '{"name":"Owner","address":"owner@example.com"}',
    '[{"name":"Ada Example","address":"ada@example.com"},{"name":null,"address":"bob@example.org"}]',
    1700000100000, 'sent', 1, 1);
INSERT INTO message_mailboxes (message_id, mailbox_id, account_id) VALUES ('MSG1', 'MBX1', 'ACCT1'), ('MSG2', 'MBX2', 'ACCT1');
"#;

#[tokio::test]
async fn migrates_a_synthetic_version_1_database_to_head_preserving_data() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("d");
    let (k, bk) = (random_key(), random_key());
    let clock = TestClock::new(T0);
    let v1 = Store::open(options(&data, &k, &bk, &clock).migrate_to_for_tests(1))
        .await
        .unwrap();
    assert_eq!(v1.info().schema_version, 1);
    v1.close().await.unwrap();
    let raw = raw_conn(&data.join("mail.db"), &k);
    assert_eq!(
        count(
            &raw,
            "SELECT count(*) FROM sqlite_master WHERE name = 'correspondents'"
        ),
        0
    );
    raw.execute_batch(V1_DATA).unwrap();
    drop(raw);

    let head = Store::open(options(&data, &k, &bk, &clock)).await.unwrap();
    assert_eq!(head.migration().from, 1);
    assert_eq!(head.migration().to, SCHEMA_VERSION);
    assert_eq!(
        head.migration().applied,
        (2..=SCHEMA_VERSION).collect::<Vec<_>>()
    );
    assert_eq!(head.info().schema_version, SCHEMA_VERSION);
    let acct = AccountId::new("ACCT1").unwrap();
    let a = acct.clone();
    let (cursor, msg_subject, suggestions) = head
        .read(move |rx| {
            let id = rx.messages().id_by_key(&a, "INBOX:1:1")?.unwrap();
            Ok::<_, StorageError>((
                rx.sync().cursor(&a)?,
                rx.messages().get(&id, None)?.unwrap().subject,
                rx.correspondents().ranked("", Some(&a), 10)?.len()
                    + rx.correspondents().ranked("a", Some(&a), 10)?.len(),
            ))
        })
        .await
        .unwrap();
    assert_eq!(cursor.as_deref(), Some("cursor-v1"));
    assert_eq!(msg_subject, "kept across migration");
    assert_eq!(suggestions, 1); // ada@ (the owner's own address is never suggested)
    // Backfilled correspondents: Ada wrote to the owner and the owner wrote to her.
    let a = acct.clone();
    let ranked = head
        .read(move |rx| rx.correspondents().ranked("ada", Some(&a), 5))
        .await
        .unwrap();
    assert_eq!(ranked[0].address, "ada@example.com");
    assert_eq!((ranked[0].received_count, ranked[0].sent_count), (1, 1));
    // Backfilled references: the root arriving now joins the v1 conversation.
    let a = acct.clone();
    let joined = head
        .transaction(move |tx| {
            tx.messages().upsert(
                &a,
                &msg("INBOX:1:9").message_id("<root@example.com>").build(),
                &UpsertOptions::default(),
            )
        })
        .await
        .unwrap();
    assert_eq!(joined.conversation_id.as_str(), "CONV1");
    // Repositories and search work on the migrated data after an index rebuild.
    assert_eq!(head.rebuild_search_index(100).await.unwrap(), 3);
    let page = head
        .read(|rx| {
            rx.search().search(
                &SearchFilter {
                    text: vec!["migration".into()],
                    ..SearchFilter::default()
                },
                None,
                None,
                10,
            )
        })
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    head.close().await.unwrap();
    // Re-opening at head applies nothing.
    let again = Store::open(options(&data, &k, &bk, &clock)).await.unwrap();
    assert!(again.migration().applied.is_empty());
    again.close().await.unwrap();
    // Migration 9 backfilled the structured From values; topics stay unknown.
    let raw = raw_conn(&data.join("mail.db"), &k);
    let row: (Option<String>, Option<String>, Option<String>) = raw
        .query_row(
            "SELECT from_address, from_domain, topic FROM messages WHERE id = 'MSG1'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(
        row,
        (
            Some("ada@example.com".to_owned()),
            Some("example.com".to_owned()),
            None
        )
    );
}

#[tokio::test]
async fn refuses_a_database_newer_than_the_code() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("d");
    let (k, bk) = (random_key(), random_key());
    let clock = TestClock::new(T0);
    Store::open(options(&data, &k, &bk, &clock))
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    raw_conn(&data.join("mail.db"), &k)
        .execute(
            "INSERT INTO schema_version (version, name, applied_at) VALUES (99, 'future', 1)",
            [],
        )
        .unwrap();
    let r = Store::open(options(&data, &k, &bk, &clock)).await;
    match r {
        Err(
            e @ StorageError::SchemaTooNew {
                found: 99,
                supported,
            },
        ) => {
            assert_eq!(supported, SCHEMA_VERSION);
            assert!(e.is_migration_failure());
        }
        other => panic!("expected SchemaTooNew, got {other:?}"),
    }
}

#[tokio::test]
async fn a_failing_migration_rolls_back_completely() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("d");
    let (k, bk) = (random_key(), random_key());
    let clock = TestClock::new(T0);
    Store::open(options(&data, &k, &bk, &clock).migrate_to_for_tests(1))
        .await
        .unwrap()
        .close()
        .await
        .unwrap();
    // Sabotage: an object migration 2 is about to create already exists.
    let raw = raw_conn(&data.join("mail.db"), &k);
    raw.execute_batch("CREATE TABLE correspondents (x INTEGER);")
        .unwrap();
    drop(raw);
    let r = Store::open(options(&data, &k, &bk, &clock)).await;
    assert!(
        matches!(r, Err(StorageError::Migration { version: 2, .. })),
        "{r:?}"
    );
    let raw = raw_conn(&data.join("mail.db"), &k);
    assert_eq!(count(&raw, "SELECT max(version) FROM schema_version"), 1);
    // DDL that ran before the failure (the blobs table) was rolled back too.
    assert_eq!(
        count(
            &raw,
            "SELECT count(*) FROM sqlite_master WHERE name = 'blobs'"
        ),
        0
    );
    raw.execute_batch("DROP TABLE correspondents;").unwrap();
    drop(raw);
    let fixed = Store::open(options(&data, &k, &bk, &clock)).await.unwrap();
    assert_eq!(
        fixed.migration().applied,
        (2..=SCHEMA_VERSION).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn version_9_counts_survive_upgrade_rollback_deletion_and_reopen() {
    use common::{at, labels_account};
    use offtray_contracts::api::ViewId;
    use offtray_storage::repos::messages::BodyInput;

    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let (k, bk) = (random_key(), random_key());
    let clock = TestClock::new(T0);
    let opts = || options(&data, &k, &bk, &clock);
    let old = Store::open(opts().migrate_to_for_tests(9)).await.unwrap();
    let (a, b) = old
        .transaction(|tx| {
            let a = labels_account(tx, "alpha");
            let b = labels_account(tx, "empty");
            for (key, placement, time) in [("first", "INBOX", T0 - 5000), ("second", "SENT", T0)] {
                let m = msg(key)
                    .received(time)
                    .mailboxes(&[placement])
                    .thread("shared")
                    .seen(false)
                    .build();
                let r = tx.messages().upsert(&a, &m, &UpsertOptions::default())?;
                if key == "first" {
                    tx.messages().put_body(
                        &r.message_id,
                        &BodyInput {
                            text: Some("Synthetic message".into()),
                            ..BodyInput::default()
                        },
                        None,
                    )?;
                }
            }
            Ok::<_, StorageError>((a, b))
        })
        .await
        .unwrap();
    old.close().await.unwrap();
    let store = Store::open(opts()).await.unwrap();
    assert_eq!(store.migration().from, 9);
    let counts = store.view_counts().await.unwrap();
    assert_eq!(counts.accounts[a.as_str()], 1);
    assert_eq!(counts.accounts[b.as_str()], 0);
    assert_eq!(counts.unified[&ViewId::Sent], 1);
    assert_eq!(counts.unified[&ViewId::All], 1);
    let account = a.clone();
    let aborted = store
        .transaction(move |tx| {
            tx.messages().remove(&account, "first")?;
            Err::<(), _>(StorageError::Validation("rollback"))
        })
        .await;
    assert!(matches!(aborted, Err(StorageError::Validation("rollback"))));
    let account = a.clone();
    let before = store
        .read(move |rx| rx.search().coverage(Some(&account)))
        .await
        .unwrap();
    assert_eq!((before.message_count, before.bodies_indexed), (2, 1));
    assert_eq!(before.oldest_indexed_at, Some(at(T0 - 5000)));
    let account = a.clone();
    store
        .transaction(move |tx| tx.messages().remove(&account, "first"))
        .await
        .unwrap();
    store.close().await.unwrap();

    let store = Store::open(opts()).await.unwrap();
    let after = store.read(|rx| rx.search().coverage(None)).await.unwrap();
    assert_eq!((after.message_count, after.bodies_indexed), (1, 0));
    assert_eq!(after.oldest_indexed_at, Some(at(T0)));
    let account = a.clone();
    let state = store
        .read(move |rx| rx.sync().state(&account))
        .await
        .unwrap();
    assert_eq!(state.coverage.message_count, 1);
    assert_eq!(state.coverage.oldest_synced_at, Some(at(T0)));
    let counts = store.view_counts().await.unwrap();
    assert_eq!(counts.accounts[a.as_str()], 0);
    assert_eq!(counts.unified[&ViewId::Sent], 1);
    store
        .transaction(move |tx| tx.accounts().delete(&a))
        .await
        .unwrap();
    let counts = store.view_counts().await.unwrap();
    assert_eq!(counts.accounts.len(), 1);
    assert_eq!(counts.accounts[b.as_str()], 0);
    assert!(counts.unified.values().all(|&n| n == 0));
    let empty = store.read(|rx| rx.search().coverage(None)).await.unwrap();
    assert_eq!(
        (
            empty.message_count,
            empty.bodies_indexed,
            empty.oldest_indexed_at
        ),
        (0, 0, None)
    );
}
