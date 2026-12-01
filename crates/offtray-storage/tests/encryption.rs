//! Encryption at rest: canaries never appear in any file, wrong key and
//! plaintext databases are refused, page tampering is detected, file modes,
//! and encrypted backups.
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

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use common::{
    TestClock, count, files_in, hex, identity, labels_account, msg, open_test_store, options,
    random_key, raw_conn,
};
use offtray_contracts::api::{DeviceKind, UpdateHostConfig};
use offtray_contracts::domain::{DraftKind, PreferencesPatch};
use offtray_contracts::ids::OperationId;
use offtray_contracts::search::SearchFilter;
use offtray_storage::repos::auth::{NewPasskey, NewSession};
use offtray_storage::repos::drafts::NewDraft;
use offtray_storage::repos::messages::{BodyInput, UpsertOptions};
use offtray_storage::repos::queues::NewMutation;
use offtray_storage::{
    BlobKind, CheckpointMode, Key256, SCHEMA_VERSION, StorageError, Store, StoreKeys,
    has_plaintext_sqlite_header,
};
use rusqlite::Connection;

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && hay.windows(needle.len()).any(|w| w == needle)
}

fn utf16(s: &str) -> Vec<u8> {
    s.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// Scan the raw bytes of every file under `dir` for every canary.
fn scan(dir: &Path, canaries: &[(&str, String)]) -> Vec<String> {
    let files = files_in(dir);
    assert!(!files.is_empty());
    for f in &files {
        let bytes = fs::read(f).unwrap();
        for (name, c) in canaries {
            assert!(
                !contains(&bytes, c.as_bytes()),
                "{name} found in {}",
                f.display()
            );
            assert!(
                !contains(&bytes, &utf16(c)),
                "{name} (UTF-16) found in {}",
                f.display()
            );
        }
    }
    files.iter().map(|f| f.display().to_string()).collect()
}

#[tokio::test]
async fn no_canary_appears_in_any_file_of_the_data_directory_or_the_backup() {
    let t = open_test_store().await;
    let tag = hex(&random_key())[..12].to_owned();
    let c = |p: &str| format!("CANARY{p}{tag}");
    let canaries: Vec<(&str, String)> = vec![
        ("subject", c("SUBJ")),
        ("text", c("TEXT")),
        ("html", c("HTML")),
        ("fts", c("FTSWORD")),
        ("blob", c("BLOB")),
        ("draft", c("DRAFT")),
        ("draft_attachment", c("DRAFTATT")),
        ("session_device", c("DEVICE")),
        ("session_hash", c("SESSIONHASHXXXXXXXXXXXXXXXXXXXXXXXX")),
        ("csrf", c("CSRFSECRET")),
        ("passkey", c("PASSKEYCRED")),
        ("prefs", c("TZ")),
        ("address", format!("canaryaddr{tag}")),
        ("display_name", c("NAME")),
        ("mutation", c("MUTATION")),
        ("event", c("EVENT")),
        ("adapter", c("ADAPTER")),
        ("origin", format!("canaryhost{tag}")),
    ];
    let cv = |name: &str| canaries.iter().find(|(n, _)| *n == name).unwrap().1.clone();
    let (subject, text, html, fts, draft_c, addr_c, name_c, mutation_c, adapter_c) = (
        cv("subject"),
        cv("text"),
        cv("html"),
        cv("fts"),
        cv("draft"),
        cv("address"),
        cv("display_name"),
        cv("mutation"),
        cv("adapter"),
    );
    let (acct, message_id) = t
        .w(move |tx| {
            let a = labels_account(tx, "acct");
            tx.accounts()
                .set_identities(&a, &[identity("owner@example.com")])?;
            let mut first = None;
            // Many messages so the WAL sees real page churn.
            for i in 0..300 {
                let m = msg(&format!("k{i}"))
                    .subject(if i == 0 { &subject } else { "filler" })
                    .from(offtray_contracts::domain::EmailAddress {
                        name: Some(name_c.clone()),
                        address: format!("{addr_c}@example.com"),
                    })
                    .build();
                let r = tx.messages().upsert(&a, &m, &UpsertOptions::default())?;
                first.get_or_insert(r.message_id);
            }
            let id = first.unwrap();
            tx.messages().put_body(
                &id,
                &BodyInput {
                    text: Some(format!("hello {text} {fts}")),
                    html: Some(format!("<p>{html}</p>")),
                    raw_headers: Some(format!("Subject: {subject}")),
                    ..BodyInput::default()
                },
                None,
            )?;
            tx.mutations().enqueue(&NewMutation {
                operation_id: OperationId::new("op1").unwrap(),
                account_id: a.clone(),
                kind: "archive".into(),
                payload: serde_json::json!({ "note": mutation_c }),
                undo: None,
                conversation_ids: Vec::new(),
                not_before: None,
            })?;
            tx.adapter_state().set(&a, &adapter_c)?;
            Ok((a, id))
        })
        .await;
    // A large raw blob (several segments) referenced by the message.
    let blob_plain = format!("raw message {} ", cv("blob"))
        .repeat(20_000)
        .into_bytes();
    let blob = t
        .store
        .put_blob(Some(acct.clone()), BlobKind::RawMessage, blob_plain.clone())
        .await
        .unwrap();
    let (mid, bid) = (message_id.clone(), blob.id.clone());
    t.w(move |tx| tx.messages().set_raw_blob(&mid, Some(&bid), None))
        .await;
    let (a2, d) = (acct.clone(), draft_c.clone());
    let draft = t
        .w(move |tx| {
            let ident = tx.accounts().identities(&a2)?.remove(0);
            let mut nd = NewDraft::new(a2.clone(), DraftKind::New, ident.id);
            nd.subject.clone_from(&d);
            nd.body_text.clone_from(&d);
            tx.drafts().create(nd)
        })
        .await;
    t.store
        .add_draft_attachment(
            draft.id.clone(),
            None,
            "note.txt".into(),
            "text/plain".into(),
            cv("draft_attachment").into_bytes(),
        )
        .await
        .unwrap();
    let (dev, hash, csrf, pk, tz, ev, origin) = (
        cv("session_device"),
        cv("session_hash"),
        cv("csrf"),
        cv("passkey"),
        cv("prefs"),
        cv("event"),
        cv("origin"),
    );
    let expires = common::at(t.clock.ms() + common::DAY);
    t.w(move |tx| {
        tx.sessions().insert(&NewSession {
            id: offtray_contracts::SessionId::new("enc-session").unwrap(),
            created_at: tx.now(),
            authenticated_at: tx.now(),
            token_hash: hash.as_bytes()[..48].to_vec(),
            csrf_secret: csrf.into_bytes(),
            kind: DeviceKind::Desktop,
            device_name: dev[..dev.len().min(64)].to_owned(),
            expires_at: expires,
        })?;
        tx.passkeys().insert(&NewPasskey {
            id: "enc-passkey".into(),
            credential_id: b"cred-1".to_vec(),
            credential: pk.into_bytes(),
            name: "Laptop".into(),
        })?;
        tx.preferences().patch(PreferencesPatch {
            timezone: Some(tz),
            ..PreferencesPatch::default()
        })?;
        let mut detail = serde_json::Map::new();
        detail.insert("note".into(), serde_json::Value::String(ev));
        tx.security_events()
            .append("session_created", None, None, &detail)?;
        tx.host_config().set(&UpdateHostConfig {
            origins: vec![format!("https://{origin}.example.com")],
            relying_party_id: Some(format!("{origin}.example.com")),
        })?;
        Ok(())
    })
    .await;

    // The index really contains the canary.
    let fts_term = cv("fts");
    let found = t
        .r(move |rx| {
            rx.search().search(
                &SearchFilter {
                    text: vec![fts_term],
                    ..SearchFilter::default()
                },
                None,
                None,
                10,
            )
        })
        .await;
    assert_eq!(found.items.len(), 1);

    // WAL populated (before any explicit checkpoint).
    let files = scan(&t.data_dir, &canaries);
    let wal = t.data_dir.join("mail.db-wal");
    assert!(files.iter().any(|f| f.ends_with("-wal")));
    assert!(
        fs::metadata(&wal).unwrap().len() > 0,
        "WAL should hold pages"
    );
    assert!(
        files.iter().any(|f| f.ends_with(".otb")),
        "blob files scanned"
    );
    t.store.checkpoint(CheckpointMode::Passive).await.unwrap();
    scan(&t.data_dir, &canaries);
    let backup_dir = t.dir.path().join("snapshot");
    let report = t.store.backup(&backup_dir).await.unwrap();
    assert_eq!(report.blob_count, 2);
    scan(&backup_dir, &canaries);
    t.store.checkpoint(CheckpointMode::Truncate).await.unwrap();
    scan(&t.data_dir, &canaries);
    for f in files_in(&t.data_dir)
        .iter()
        .chain(files_in(&backup_dir).iter())
    {
        if f.extension().is_some_and(|e| e == "db") {
            assert!(!has_plaintext_sqlite_header(f).unwrap());
        }
        assert_eq!(
            fs::metadata(f).unwrap().permissions().mode() & 0o777,
            0o600,
            "{}",
            f.display()
        );
    }
    // The snapshot opens with the same keys and holds the data.
    let snap = Store::open(options(&backup_dir, &t.db_key, &t.blob_key, &t.clock))
        .await
        .unwrap();
    let text_c = cv("text");
    let mid = message_id.clone();
    let body = snap
        .read(move |rx| rx.messages().body(&mid, None))
        .await
        .unwrap()
        .unwrap();
    assert!(body.text.unwrap().contains(&text_c));
    assert_eq!(
        snap.read_blob(&blob.id, 10 << 20).await.unwrap(),
        blob_plain
    );
}

#[tokio::test]
async fn reports_the_verified_encryption_state() {
    let t = open_test_store().await;
    let info = t.store.info();
    assert!(info.encrypted);
    assert_eq!(info.cipher, "sqlcipher");
    assert_eq!(info.schema_version, SCHEMA_VERSION);
    assert_eq!(info.encryption.hmac_algorithm, "HMAC_SHA512");
    assert_eq!(info.encryption.page_size, 4096);
    assert!(info.encryption.cipher_version.starts_with("4."));
    if cfg!(target_vendor = "apple") {
        assert_eq!(info.encryption.provider, "commoncrypto");
    }
    let status = t.store.storage_status();
    assert!(status.encrypted);
    assert_eq!(status.schema_version, SCHEMA_VERSION);
    assert!(t.store.integrity_check().await.unwrap().is_empty());
}

#[tokio::test]
async fn creates_the_data_directory_0700_and_files_0600() {
    let t = open_test_store().await;
    t.w(|tx| Ok(labels_account(tx, "a"))).await;
    t.store
        .put_blob(None, BlobKind::Other, b"x".to_vec())
        .await
        .unwrap();
    assert_eq!(
        fs::metadata(&t.data_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(
        fs::metadata(t.data_dir.join("blobs"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    for f in files_in(&t.data_dir) {
        assert_eq!(
            fs::metadata(&f).unwrap().permissions().mode() & 0o777,
            0o600,
            "{}",
            f.display()
        );
    }
    // An existing, too-open directory is tightened.
    t.store.close().await.unwrap();
    fs::set_permissions(&t.data_dir, fs::Permissions::from_mode(0o755)).unwrap();
    let _again = t.open_again().await;
    assert_eq!(
        fs::metadata(&t.data_dir).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[tokio::test]
async fn a_wrong_key_fails_with_a_typed_error_and_leaves_the_file_intact() {
    let t = open_test_store().await;
    t.w(|tx| Ok(labels_account(tx, "a"))).await;
    t.store.close().await.unwrap();
    let before = fs::read(t.data_dir.join("mail.db")).unwrap();
    let wrong = Store::open(options(&t.data_dir, &random_key(), &t.blob_key, &t.clock)).await;
    assert!(matches!(wrong, Err(StorageError::WrongKey)));
    assert!(wrong.unwrap_err().is_key_rejected());
    assert_eq!(fs::read(t.data_dir.join("mail.db")).unwrap(), before);
    let again = t.open_again().await;
    assert_eq!(
        again.read(|rx| rx.accounts().list()).await.unwrap().len(),
        1
    );
}

#[test]
fn refuses_malformed_or_shared_keys() {
    assert!(Key256::from_bytes(&[1u8; 16]).is_err());
    assert!(Key256::from_bytes(&[0u8; 32]).is_err());
    let k = Key256::from_bytes(&[7u8; 32]).unwrap();
    assert!(matches!(
        StoreKeys::new(k.clone(), k.clone()),
        Err(StorageError::Validation(_))
    ));
    assert_eq!(format!("{k:?}"), "Key256(<redacted>)");
}

#[tokio::test]
async fn refuses_to_open_a_plaintext_database() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("plain");
    fs::create_dir_all(&data).unwrap();
    let plain = Connection::open(data.join("mail.db")).unwrap();
    plain
        .execute_batch("CREATE TABLE t (x); INSERT INTO t VALUES (1);")
        .unwrap();
    drop(plain);
    assert!(has_plaintext_sqlite_header(&data.join("mail.db")).unwrap());
    let r = Store::open(options(
        &data,
        &random_key(),
        &random_key(),
        &TestClock::new(common::T0),
    ))
    .await;
    assert!(matches!(r, Err(StorageError::PlaintextDatabase)));
}

#[tokio::test]
async fn a_fresh_file_never_starts_with_the_magic_and_is_unreadable_without_the_key() {
    let t = open_test_store().await;
    t.store.close().await.unwrap();
    let p = t.data_dir.join("mail.db");
    assert_ne!(&fs::read(&p).unwrap()[..16], b"SQLite format 3\0");
    let raw = Connection::open(&p).unwrap();
    assert!(
        raw.query_row("SELECT count(*) FROM sqlite_master", [], |r| r
            .get::<_, i64>(0))
            .is_err()
    );
    // A keyed raw connection reads it (the raw key literal is the format).
    assert!(
        count(
            &raw_conn(&p, &t.db_key),
            "SELECT count(*) FROM sqlite_master"
        ) > 10
    );
}

#[tokio::test]
async fn sqlcipher_page_hmac_detects_a_flipped_byte() {
    let t = open_test_store().await;
    t.w(|tx| {
        let a = labels_account(tx, "a");
        for i in 0..400 {
            tx.messages().upsert(
                &a,
                &msg(&format!("p{i}"))
                    .subject(&"padding ".repeat(40))
                    .build(),
                &UpsertOptions::default(),
            )?;
        }
        Ok(())
    })
    .await;
    t.store.close().await.unwrap();
    let file = t.data_dir.join("mail.db");
    let mut bytes = fs::read(&file).unwrap();
    assert!(bytes.len() > 40 * 4096);
    // Flip one byte in a page in the middle, leaving page 1 intact.
    let offset = (bytes.len() / 4096 / 2) * 4096 + 1000;
    bytes[offset] ^= 0xff;
    fs::write(&file, &bytes).unwrap();
    let again = t.open_again().await;
    let problems = again.integrity_check().await;
    match problems {
        Ok(p) => assert!(
            p.iter().any(|m| m.contains("HMAC") || m.contains("page")),
            "integrity check must report the tampered page: {p:?}"
        ),
        Err(e) => assert!(matches!(e, StorageError::Corrupt(_)), "{e:?}"),
    }
    // Reading every page (a VACUUM INTO elsewhere) fails on the tampered page.
    let raw = raw_conn(&file, &t.db_key);
    let target = t.dir.path().join("copy.db");
    let err = raw
        .execute("VACUUM INTO ?1", [target.to_str().unwrap()])
        .expect_err("reading the tampered page must fail");
    assert_eq!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::DatabaseCorrupt)
    );
}

#[tokio::test]
async fn the_online_backup_api_also_works_with_sqlcipher() {
    // The store snapshots with VACUUM INTO (compact, no stale free pages);
    // this documents that rusqlite's backup API works too when the
    // destination is keyed with the same key.
    let t = open_test_store().await;
    t.w(|tx| Ok(labels_account(tx, "a"))).await;
    let src = t.raw();
    let dest = t.dir.path().join("api-backup.db");
    let mut dst = raw_conn(&dest, &t.db_key);
    rusqlite::backup::Backup::new(&src, &mut dst)
        .unwrap()
        .run_to_completion(256, std::time::Duration::ZERO, None)
        .unwrap();
    drop(dst);
    assert!(!has_plaintext_sqlite_header(&dest).unwrap());
    assert_eq!(
        count(&raw_conn(&dest, &t.db_key), "SELECT count(*) FROM accounts"),
        1
    );
    assert!(
        Connection::open(&dest)
            .unwrap()
            .query_row("SELECT count(*) FROM sqlite_master", [], |r| r
                .get::<_, i64>(0))
            .is_err()
    );
}

#[tokio::test]
async fn backup_refuses_a_non_empty_directory() {
    let t = open_test_store().await;
    let dir = t.dir.path().join("busy");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("x"), b"x").unwrap();
    assert!(matches!(
        t.store.backup(&dir).await,
        Err(StorageError::Validation(_))
    ));
}
