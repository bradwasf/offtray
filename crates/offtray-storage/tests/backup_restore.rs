//! Backup manifests, verified restore copies and the archive container:
//! a backup restores into a fresh directory that opens with the same keys
//! and holds the same data; modified, truncated, missing or foreign files
//! are refused; the archive round-trips and refuses malformed input.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::{files_in, hex, labels_account, msg, open_test_store, options, random_key};
use offtray_contracts::ids::MessageId;
use offtray_storage::backup::{
    self, BackupError, MANIFEST_FILE, MANIFEST_MAC_FILE, copy_verified, pack, read_manifest,
    snapshot_info, unpack, verify_in_place,
};
use offtray_storage::repos::messages::{BodyInput, UpsertOptions};
use offtray_storage::{BlobId, BlobKind, Key256, SCHEMA_VERSION, Store};

struct Fixture {
    t: common::TestStore,
    backup: PathBuf,
    message: MessageId,
    blob: BlobId,
    blob_plain: Vec<u8>,
    canary: String,
}

async fn fixture() -> Fixture {
    let t = open_test_store().await;
    let canary = format!("CANARYRESTORE{}", &hex(&random_key())[..12]);
    let c = canary.clone();
    let (acct, message) = t
        .w(move |tx| {
            let a = labels_account(tx, "acct");
            let r = tx.messages().upsert(
                &a,
                &msg("k1").subject(&c).build(),
                &UpsertOptions::default(),
            )?;
            tx.messages().put_body(
                &r.message_id,
                &BodyInput {
                    text: Some(format!("body {c}")),
                    ..BodyInput::default()
                },
                None,
            )?;
            Ok((a, r.message_id))
        })
        .await;
    let blob_plain = format!("attachment {canary} ").repeat(9_000).into_bytes();
    let blob = t
        .store
        .put_blob(Some(acct), BlobKind::Attachment, blob_plain.clone())
        .await
        .unwrap();
    let (m, b) = (message.clone(), blob.id.clone());
    t.w(move |tx| tx.messages().set_raw_blob(&m, Some(&b), None))
        .await;
    let backup = t.dir.path().join("backup");
    let report = t.store.backup(&backup).await.unwrap();
    assert_eq!(report.blob_count, 1);
    assert_eq!(report.manifest.files.len(), 2);
    assert_eq!(report.manifest.schema_version, SCHEMA_VERSION);
    Fixture {
        t,
        backup,
        message,
        blob: blob.id,
        blob_plain,
        canary,
    }
}

fn key(bytes: &[u8; 32]) -> Key256 {
    Key256::from_bytes(bytes).unwrap()
}

fn blob_file(dir: &Path) -> PathBuf {
    files_in(&dir.join("blobs"))
        .into_iter()
        .find(|p| p.extension().is_some_and(|e| e == "otb"))
        .unwrap()
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}

#[tokio::test]
async fn a_backup_restores_into_a_fresh_directory_with_the_same_data() {
    let f = fixture().await;
    let db_key = key(&f.t.db_key);
    // The backup directory holds exactly the data files and the manifest.
    let mut names: Vec<String> = files_in(&f.backup)
        .iter()
        .map(|p| {
            p.strip_prefix(&f.backup)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names.len(), 4, "{names:?}");
    assert!(names.contains(&MANIFEST_FILE.to_owned()));
    assert!(names.contains(&MANIFEST_MAC_FILE.to_owned()));
    for p in files_in(&f.backup) {
        let bytes = fs::read(&p).unwrap();
        assert!(!contains(&bytes, f.canary.as_bytes()), "{}", p.display());
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let manifest = read_manifest(&f.backup, &db_key).unwrap();
    assert_eq!(manifest.blob_count(), 1);
    assert!(manifest.total_bytes() > 9_000);
    let staging = f.t.dir.path().join("restored");
    let report = copy_verified(&f.backup, &staging, &manifest).unwrap();
    assert_eq!(report.files, 2);
    assert_eq!(report.ignored, 0);
    let info = snapshot_info(&staging.join("mail.db"), &db_key).unwrap();
    assert_eq!(info.schema_version, SCHEMA_VERSION);
    assert_eq!((info.accounts, info.messages, info.blobs), (1, 1, 1));
    assert_eq!(
        fs::metadata(&staging).unwrap().permissions().mode() & 0o777,
        0o700
    );

    let restored = Store::open(options(&staging, &f.t.db_key, &f.t.blob_key, &f.t.clock))
        .await
        .unwrap();
    let mid = f.message.clone();
    let body = restored
        .read(move |rx| rx.messages().body(&mid, None))
        .await
        .unwrap()
        .unwrap();
    assert!(body.text.unwrap().contains(&f.canary));
    assert_eq!(
        restored.read_blob(&f.blob, 10 << 20).await.unwrap(),
        f.blob_plain
    );
    assert_eq!(
        restored.integrity_check().await.unwrap(),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn other_keys_and_a_modified_manifest_are_refused() {
    let f = fixture().await;
    assert!(matches!(
        read_manifest(&f.backup, &key(&random_key())),
        Err(BackupError::ManifestRejected)
    ));
    let path = f.backup.join(MANIFEST_FILE);
    let text = fs::read_to_string(&path).unwrap();
    fs::write(&path, text.replacen("\"size\": ", "\"size\": 1", 1)).unwrap();
    assert!(matches!(
        read_manifest(&f.backup, &key(&f.t.db_key)),
        Err(BackupError::ManifestRejected)
    ));
    fs::remove_file(f.backup.join(MANIFEST_MAC_FILE)).unwrap();
    assert!(matches!(
        read_manifest(&f.backup, &key(&f.t.db_key)),
        Err(BackupError::NotABackup(_))
    ));
}

#[tokio::test]
async fn modified_truncated_and_missing_files_are_refused() {
    let f = fixture().await;
    let db_key = key(&f.t.db_key);
    let manifest = read_manifest(&f.backup, &db_key).unwrap();
    let staging = |n: &str| f.t.dir.path().join(n);

    // One flipped bit in a blob file.
    let blob = blob_file(&f.backup);
    let original = fs::read(&blob).unwrap();
    let mut bad = original.clone();
    bad[100] ^= 1;
    fs::write(&blob, &bad).unwrap();
    assert!(matches!(
        copy_verified(&f.backup, &staging("a"), &manifest),
        Err(BackupError::Mismatch(p)) if p.starts_with("blobs/")
    ));
    fs::write(&blob, &original).unwrap();

    // A truncated database.
    let db = f.backup.join("mail.db");
    let db_bytes = fs::read(&db).unwrap();
    fs::write(&db, &db_bytes[..db_bytes.len() - 4096]).unwrap();
    assert!(matches!(
        copy_verified(&f.backup, &staging("b"), &manifest),
        Err(BackupError::Mismatch(p)) if p == "mail.db"
    ));
    fs::write(&db, &db_bytes).unwrap();

    // A missing blob.
    fs::remove_file(&blob).unwrap();
    assert!(matches!(
        copy_verified(&f.backup, &staging("c"), &manifest),
        Err(BackupError::Missing(_))
    ));
    fs::write(&blob, &original).unwrap();

    // An unlisted extra file is ignored (e.g. Finder's .DS_Store) and counted.
    fs::write(f.backup.join(".DS_Store"), b"x").unwrap();
    let report = copy_verified(&f.backup, &staging("d"), &manifest).unwrap();
    assert_eq!(report.ignored, 1);
    assert!(!staging("d").join(".DS_Store").exists());

    // The staging directory must be new or empty.
    assert!(copy_verified(&f.backup, &staging("d"), &manifest).is_err());
}

#[tokio::test]
async fn the_archive_round_trips_and_refuses_malformed_input() {
    let f = fixture().await;
    let db_key = key(&f.t.db_key);
    let manifest = read_manifest(&f.backup, &db_key).unwrap();
    let mut archive = Vec::new();
    assert_eq!(pack(&f.backup, &manifest, &mut archive).unwrap(), 4);
    assert!(!contains(&archive, f.canary.as_bytes()));

    let out = f.t.dir.path().join("unpacked");
    let report = unpack(&mut &archive[..], &out).unwrap();
    assert_eq!(report.files, 2);
    let again = read_manifest(&out, &db_key).unwrap();
    assert_eq!(again, manifest);
    verify_in_place(&out, &again).unwrap();
    assert!(!out.join(MANIFEST_FILE).exists());
    let restored = Store::open(options(&out, &f.t.db_key, &f.t.blob_key, &f.t.clock))
        .await
        .unwrap();
    assert_eq!(
        restored.read_blob(&f.blob, 10 << 20).await.unwrap(),
        f.blob_plain
    );

    let n = |i: usize| f.t.dir.path().join(format!("bad{i}"));
    // Truncated anywhere, extended, or not an archive at all.
    for (i, cut) in [3usize, 20, archive.len() / 2, archive.len() - 1]
        .into_iter()
        .enumerate()
    {
        assert!(unpack(&mut &archive[..cut], &n(i)).is_err(), "cut {cut}");
    }
    let mut longer = archive.clone();
    longer.push(0);
    assert!(unpack(&mut &longer[..], &n(10)).is_err());
    let mut wrong = archive.clone();
    wrong[0] = b'X';
    assert!(unpack(&mut &wrong[..], &n(11)).is_err());

    // A path outside the allowed set.
    let mut evil = Vec::new();
    evil.extend_from_slice(b"OTBA\x01\0\0\0\x01");
    let p = b"../escape";
    evil.extend_from_slice(&u16::try_from(p.len()).unwrap().to_be_bytes());
    evil.extend_from_slice(p);
    evil.extend_from_slice(&1u64.to_be_bytes());
    evil.push(b'x');
    evil.push(0);
    evil.extend_from_slice(&1u64.to_be_bytes());
    assert!(matches!(
        unpack(&mut &evil[..], &n(12)),
        Err(BackupError::Archive(_))
    ));
    assert!(!f.t.dir.path().join("escape").exists());

    // A modified data file inside an otherwise well-formed archive is caught
    // by the manifest check.
    let pos = archive.windows(4).position(|w| w == b"OTBL").unwrap();
    let mut flipped = archive.clone();
    flipped[pos + 60] ^= 1;
    let out2 = n(13);
    unpack(&mut &flipped[..], &out2).unwrap();
    let m2 = read_manifest(&out2, &db_key).unwrap();
    assert!(matches!(
        verify_in_place(&out2, &m2),
        Err(BackupError::Mismatch(_))
    ));
    // ... and so is an extra file.
    let out3 = n(14);
    unpack(&mut &archive[..], &out3).unwrap();
    fs::write(out3.join("blobs").join("stray"), b"x").unwrap();
    assert!(matches!(
        verify_in_place(&out3, &manifest),
        Err(BackupError::Unlisted(_))
    ));
    let _ = backup::tighten_tree(&out3);
}

#[tokio::test]
async fn a_backup_records_the_schema_a_restore_checks_against_this_build() {
    let t = open_test_store().await;
    // A database written by a newer build (simulated): the manifest and the
    // snapshot both report its schema, which `restore` compares with
    // SCHEMA_VERSION before it opens anything.
    let newer = i64::from(SCHEMA_VERSION) + 1;
    t.raw()
        .execute(
            "INSERT INTO schema_version (version, name, applied_at) VALUES (?1, 'future', 0)",
            [newer],
        )
        .unwrap();
    let backup = t.dir.path().join("backup");
    let report = t.store.backup(&backup).await.unwrap();
    assert_eq!(i64::from(report.manifest.schema_version), newer);
    let db_key = key(&t.db_key);
    let manifest = read_manifest(&backup, &db_key).unwrap();
    assert_eq!(i64::from(manifest.schema_version), newer);
    let staging = t.dir.path().join("restored");
    copy_verified(&backup, &staging, &manifest).unwrap();
    let info = snapshot_info(&staging.join("mail.db"), &db_key).unwrap();
    assert_eq!(i64::from(info.schema_version), newer);
    // This build refuses to open it.
    assert!(
        Store::open(options(&staging, &t.db_key, &t.blob_key, &t.clock))
            .await
            .is_err()
    );
}
