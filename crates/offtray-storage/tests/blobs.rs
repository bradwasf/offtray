//! Sealed blob store: round trips, streaming in bounded memory, tamper /
//! truncation / reordering / cross-blob swap detection, key separation,
//! atomic writes, accounting and the orphan sweep.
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
use std::path::PathBuf;
use std::time::{Duration, SystemTime};

use common::{
    HOUR, TestStore, files_in, labels_account, msg, open_test_store, options, random_key,
};
use offtray_storage::repos::messages::UpsertOptions;
use offtray_storage::{BlobId, BlobInfo, BlobKind, SEGMENT_BYTES, StorageError, Store};

const HEADER: usize = 48;
const SEG_CT: usize = SEGMENT_BYTES + 16;

fn random_bytes(n: usize) -> Vec<u8> {
    let mut v = vec![0u8; n];
    aws_lc_rs::rand::fill(&mut v).unwrap();
    v
}

fn path(t: &TestStore, id: &BlobId) -> PathBuf {
    let s = id.as_str();
    t.data_dir
        .join("blobs")
        .join(&s[24..])
        .join(format!("{s}.otb"))
}

async fn put(t: &TestStore, data: Vec<u8>) -> BlobInfo {
    t.store.put_blob(None, BlobKind::Other, data).await.unwrap()
}

async fn read_all_chunks(store: &Store, id: &BlobId) -> Result<Vec<Vec<u8>>, StorageError> {
    let mut r = store.open_blob(id).await?;
    let mut out = Vec::new();
    while let Some(c) = r.next_chunk().await? {
        out.push(c);
    }
    Ok(out)
}

#[tokio::test]
async fn round_trips_blobs_of_every_shape_and_streams_them_in_segments() {
    let t = open_test_store().await;
    for (n, segments) in [
        (0, 1),
        (1, 1),
        (SEGMENT_BYTES - 1, 1),
        (SEGMENT_BYTES, 2), // a full segment plus an empty final one
        (2 * SEGMENT_BYTES, 3),
        (3 * SEGMENT_BYTES + 12_345, 4),
    ] {
        let data = random_bytes(n);
        let info = put(&t, data.clone()).await;
        assert_eq!(info.size_bytes, n as u64);
        assert_eq!(info.stored_bytes, (HEADER + n + 16 * segments) as u64);
        assert_eq!(
            fs::metadata(path(&t, &info.id)).unwrap().len(),
            info.stored_bytes
        );
        let chunks = read_all_chunks(&t.store, &info.id).await.unwrap();
        assert_eq!(chunks.len(), segments, "size {n}");
        assert!(chunks.iter().all(|c| c.len() <= SEGMENT_BYTES));
        assert_eq!(chunks.concat(), data);
        assert_eq!(t.store.read_blob(&info.id, n as u64).await.unwrap(), data);
    }
}

#[tokio::test]
async fn writes_incrementally_aborts_and_bounds_reads() {
    let t = open_test_store().await;
    let mut w = t
        .store
        .blob_writer(None, BlobKind::DraftAttachment)
        .await
        .unwrap();
    let pieces: Vec<Vec<u8>> = (0..10).map(|_| random_bytes(70_000)).collect();
    for p in &pieces {
        w.write(p).await.unwrap();
    }
    let info = w.finish().await.unwrap();
    assert_eq!(info.size_bytes, 700_000);
    assert_eq!(
        t.store.read_blob(&info.id, 1 << 20).await.unwrap(),
        pieces.concat()
    );
    assert!(matches!(
        t.store.read_blob(&info.id, 699_999).await,
        Err(StorageError::BlobTooLarge {
            size: 700_000,
            limit: 699_999
        })
    ));
    // Abort and drop leave no file behind (not even in tmp).
    let mut aborted = t.store.blob_writer(None, BlobKind::Other).await.unwrap();
    aborted.write(&random_bytes(300_000)).await.unwrap();
    aborted.abort().await;
    let mut dropped = t.store.blob_writer(None, BlobKind::Other).await.unwrap();
    dropped.write(&random_bytes(10)).await.unwrap();
    drop(dropped);
    assert!(files_in(&t.data_dir.join("blobs").join("tmp")).is_empty());
    assert_eq!(files_in(&t.data_dir.join("blobs")).len(), 1);
    let usage = t.r(|rx| rx.blobs().usage(None)).await;
    assert_eq!((usage.count, usage.bytes), (1, 700_000));
    assert!(matches!(
        t.store
            .read_blob(&BlobId::new("01ARZ3NDEKTSV4RRFFQ69G5FAV").unwrap(), 10)
            .await,
        Err(StorageError::NotFound("blob"))
    ));
    assert!(BlobId::new("../../etc/passwd").is_err());
}

async fn expect_integrity_error(t: &TestStore, id: &BlobId, what: &str) {
    let r = read_all_chunks(&t.store, id).await;
    assert!(
        matches!(r, Err(StorageError::BlobIntegrity)),
        "{what}: {r:?}"
    );
    let r = t.store.read_blob(id, u64::MAX).await;
    assert!(
        matches!(r, Err(StorageError::BlobIntegrity)),
        "{what} (read_blob): {r:?}"
    );
}

#[tokio::test]
async fn detects_tampering_truncation_reordering_and_swaps() {
    let t = open_test_store().await;
    let size = 3 * SEGMENT_BYTES + 100;
    let original = random_bytes(size);

    // A modified byte in segment 1: segment 0 is still returned, then the error.
    let a = put(&t, original.clone()).await;
    let p = path(&t, &a.id);
    let mut bytes = fs::read(&p).unwrap();
    bytes[HEADER + SEG_CT + 10] ^= 1;
    fs::write(&p, &bytes).unwrap();
    let mut r = t.store.open_blob(&a.id).await.unwrap();
    assert_eq!(
        r.next_chunk().await.unwrap().unwrap(),
        original[..SEGMENT_BYTES]
    );
    assert!(matches!(
        r.next_chunk().await,
        Err(StorageError::BlobIntegrity)
    ));
    expect_integrity_error(&t, &a.id, "flipped byte").await;

    // Truncated at a segment boundary (final segment dropped).
    let b = put(&t, original.clone()).await;
    let p = path(&t, &b.id);
    let bytes = fs::read(&p).unwrap();
    fs::write(&p, &bytes[..HEADER + 3 * SEG_CT]).unwrap();
    expect_integrity_error(&t, &b.id, "truncated at boundary").await;

    // Truncated inside a segment.
    let c = put(&t, original.clone()).await;
    let p = path(&t, &c.id);
    let bytes = fs::read(&p).unwrap();
    fs::write(&p, &bytes[..HEADER + SEG_CT + 500]).unwrap();
    expect_integrity_error(&t, &c.id, "truncated mid-segment").await;

    // Reordered segments 0 and 1.
    let d = put(&t, original.clone()).await;
    let p = path(&t, &d.id);
    let mut bytes = fs::read(&p).unwrap();
    let s0: Vec<u8> = bytes[HEADER..HEADER + SEG_CT].to_vec();
    let s1: Vec<u8> = bytes[HEADER + SEG_CT..HEADER + 2 * SEG_CT].to_vec();
    bytes[HEADER..HEADER + SEG_CT].copy_from_slice(&s1);
    bytes[HEADER + SEG_CT..HEADER + 2 * SEG_CT].copy_from_slice(&s0);
    fs::write(&p, &bytes).unwrap();
    expect_integrity_error(&t, &d.id, "reordered").await;

    // Segment 1 swapped in from another blob with identical plaintext.
    let e = put(&t, original.clone()).await;
    let f = put(&t, original.clone()).await;
    let (pe, pf) = (path(&t, &e.id), path(&t, &f.id));
    let mut be = fs::read(&pe).unwrap();
    let bf = fs::read(&pf).unwrap();
    be[HEADER + SEG_CT..HEADER + 2 * SEG_CT]
        .copy_from_slice(&bf[HEADER + SEG_CT..HEADER + 2 * SEG_CT]);
    fs::write(&pe, &be).unwrap();
    expect_integrity_error(&t, &e.id, "cross-blob segment").await;

    // A whole file moved under another blob's id (header and all).
    let g = put(&t, original.clone()).await;
    fs::copy(&pf, path(&t, &g.id)).unwrap();
    expect_integrity_error(&t, &g.id, "file swapped").await;
    assert_eq!(t.store.read_blob(&f.id, u64::MAX).await.unwrap(), original);

    // Appended bytes after the final segment.
    let h = put(&t, original.clone()).await;
    let p = path(&t, &h.id);
    let mut bytes = fs::read(&p).unwrap();
    bytes.extend_from_slice(&[0u8; 32]);
    fs::write(&p, &bytes).unwrap();
    expect_integrity_error(&t, &h.id, "appended").await;

    // Header: modified salt, modified reserved byte, bad magic.
    for (off, label) in [
        (20usize, "salt"),
        (6, "reserved"),
        (0, "magic"),
        (45, "nonce prefix"),
    ] {
        let x = put(&t, original.clone()).await;
        let p = path(&t, &x.id);
        let mut bytes = fs::read(&p).unwrap();
        bytes[off] ^= 0x80;
        fs::write(&p, &bytes).unwrap();
        expect_integrity_error(&t, &x.id, label).await;
    }

    // The same plaintext twice never yields the same file (fresh salt and nonce prefix).
    assert_ne!(
        fs::read(path(&t, &f.id)).unwrap()[..64],
        fs::read(path(&t, &h.id)).unwrap()[..64]
    );
    assert!(
        !fs::read(path(&t, &f.id))
            .unwrap()
            .windows(32)
            .any(|w| w == &original[..32])
    );
}

#[tokio::test]
async fn blobs_use_their_own_key() {
    let t = open_test_store().await;
    let info = put(&t, random_bytes(1000)).await;
    t.store.close().await.unwrap();
    // Same database key, different blob key: the database opens, the blob does not.
    let other = Store::open(options(&t.data_dir, &t.db_key, &random_key(), &t.clock))
        .await
        .unwrap();
    assert!(matches!(
        other.read_blob(&info.id, u64::MAX).await,
        Err(StorageError::BlobIntegrity)
    ));
}

#[tokio::test]
async fn release_happens_after_commit_and_rollback_keeps_files() {
    let t = open_test_store().await;
    let (a, m) = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            let m = tx
                .messages()
                .upsert(&a, &msg("x").build(), &UpsertOptions::default())?;
            Ok((a, m.message_id))
        })
        .await;
    let b1 = t
        .store
        .put_blob(Some(a.clone()), BlobKind::RawMessage, b"one".to_vec())
        .await
        .unwrap();
    let b2 = t
        .store
        .put_blob(Some(a.clone()), BlobKind::RawMessage, b"two".to_vec())
        .await
        .unwrap();
    let (m2, id1) = (m.clone(), b1.id.clone());
    t.w(move |tx| tx.messages().set_raw_blob(&m2, Some(&id1), None))
        .await;
    // A failing transaction that would replace the blob keeps everything.
    let (m2, id2) = (m.clone(), b2.id.clone());
    let failed: Result<(), StorageError> = t
        .store
        .transaction(move |tx| {
            tx.messages().set_raw_blob(&m2, Some(&id2), None)?;
            Err(StorageError::InvalidState("rolled back"))
        })
        .await;
    assert!(failed.is_err());
    assert!(path(&t, &b1.id).exists());
    // Replacing deletes the previous file after commit.
    let (m2, id2) = (m.clone(), b2.id.clone());
    t.w(move |tx| tx.messages().set_raw_blob(&m2, Some(&id2), None))
        .await;
    assert!(!path(&t, &b1.id).exists());
    let a2 = a.clone();
    t.w(move |tx| tx.messages().remove(&a2, "x")).await;
    assert!(!path(&t, &b2.id).exists());
    let usage = t.r(|rx| rx.blobs().usage(None)).await;
    assert_eq!(usage.count, 0);
}

#[tokio::test]
async fn a_blob_cannot_be_linked_across_accounts() {
    let t = open_test_store().await;
    let (a, b, mb) = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            let b = labels_account(tx, "b");
            let mb = tx
                .messages()
                .upsert(&b, &msg("y").build(), &UpsertOptions::default())?;
            Ok((a, b, mb.message_id))
        })
        .await;
    let blob = t
        .store
        .put_blob(Some(a), BlobKind::RawMessage, b"raw".to_vec())
        .await
        .unwrap();
    let r = t
        .store
        .transaction(move |tx| tx.messages().set_raw_blob(&mb, Some(&blob.id), None))
        .await;
    assert!(matches!(r, Err(StorageError::Validation(_))));
    let _ = b;
}

#[tokio::test]
async fn sweeps_unreferenced_unregistered_and_temporary_files_but_keeps_referenced_ones() {
    let t = open_test_store().await;
    let (a, m) = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            let m = tx
                .messages()
                .upsert(&a, &msg("x").build(), &UpsertOptions::default())?;
            Ok((a, m.message_id))
        })
        .await;
    let referenced = t
        .store
        .put_blob(Some(a.clone()), BlobKind::RawMessage, b"raw".to_vec())
        .await
        .unwrap();
    let (m2, rid) = (m.clone(), referenced.id.clone());
    t.w(move |tx| tx.messages().set_raw_blob(&m2, Some(&rid), None))
        .await;
    let orphan = t
        .store
        .put_blob(Some(a.clone()), BlobKind::RawMessage, b"orphan".to_vec())
        .await
        .unwrap();
    // A sealed file whose registration never committed (crash between the
    // file and the database).
    let unregistered = t
        .store
        .put_blob(None, BlobKind::Other, b"lost".to_vec())
        .await
        .unwrap();
    let lost_path = path(&t, &unregistered.id);
    let raw = t.raw();
    raw.execute(
        "DELETE FROM blobs WHERE id = ?1",
        [unregistered.id.as_str()],
    )
    .unwrap();
    drop(raw);
    // An abandoned temp file.
    let tmp = t
        .data_dir
        .join("blobs")
        .join("tmp")
        .join("01ARZ3NDEKTSV4RRFFQ69G5FAV.tmp");
    fs::write(&tmp, b"partial").unwrap();
    // Fresh files are protected by the age threshold.
    let fresh = t
        .store
        .sweep_orphan_blobs(Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(
        (
            fresh.unreferenced,
            fresh.unregistered_files,
            fresh.temp_files
        ),
        (0, 0, 0)
    );
    // Age everything by two hours (clock for rows, mtimes for files).
    t.clock.advance(2 * HOUR);
    let old = SystemTime::now() - Duration::from_secs(2 * 3600);
    for f in files_in(&t.data_dir.join("blobs")) {
        fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(old)
            .unwrap();
    }
    let swept = t
        .store
        .sweep_orphan_blobs(Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(
        (
            swept.unreferenced,
            swept.unregistered_files,
            swept.temp_files
        ),
        (1, 1, 1)
    );
    assert!(path(&t, &referenced.id).exists());
    assert!(!path(&t, &orphan.id).exists());
    assert!(!lost_path.exists());
    assert!(!tmp.exists());
    assert_eq!(t.store.read_blob(&referenced.id, 10).await.unwrap(), b"raw");
}

#[tokio::test]
async fn sealed_blobs_register_inside_the_referencing_transaction() {
    let t = open_test_store().await;
    let (a, m) = t
        .w(|tx| {
            let a = labels_account(tx, "a");
            let m = tx
                .messages()
                .upsert(&a, &msg("x").build(), &UpsertOptions::default())?;
            Ok((a, m.message_id))
        })
        .await;
    let sealed = t
        .store
        .seal_blob(
            Some(a.clone()),
            BlobKind::RawMessage,
            b"raw source".to_vec(),
        )
        .await
        .unwrap();
    assert!(path(&t, sealed.id()).exists());
    let id = sealed.id().clone();
    // Not registered yet: not readable.
    assert!(matches!(
        t.store.read_blob(&id, 100).await,
        Err(StorageError::NotFound("blob"))
    ));
    let (m2, s2) = (m.clone(), sealed.clone());
    t.w(move |tx| {
        let info = tx.blobs().register_sealed(&s2)?;
        tx.messages().set_raw_blob(&m2, Some(&info.id), None)
    })
    .await;
    assert_eq!(t.store.read_blob(&id, 100).await.unwrap(), b"raw source");
    // A sealed blob whose transaction rolled back is an orphan for the sweep.
    let lost = t
        .store
        .seal_blob(Some(a), BlobKind::RawMessage, b"lost".to_vec())
        .await
        .unwrap();
    let l2 = lost.clone();
    let r: Result<(), StorageError> = t
        .store
        .transaction(move |tx| {
            tx.blobs().register_sealed(&l2)?;
            Err(StorageError::InvalidState("rolled back"))
        })
        .await;
    assert!(r.is_err());
    t.clock.advance(2 * HOUR);
    let old = SystemTime::now() - Duration::from_secs(2 * 3600);
    fs::File::options()
        .write(true)
        .open(path(&t, lost.id()))
        .unwrap()
        .set_modified(old)
        .unwrap();
    let swept = t
        .store
        .sweep_orphan_blobs(Duration::from_secs(3600))
        .await
        .unwrap();
    assert_eq!(swept.unregistered_files, 1);
    assert!(!path(&t, lost.id()).exists());
    assert!(path(&t, &id).exists());
    // release_memory works on a live store.
    t.store.release_memory().await.unwrap();
}
