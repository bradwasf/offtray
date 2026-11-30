//! The 100 000-message `large` dataset syncs lazily in bounded memory.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stderr
)]

mod common;

use std::time::Instant as WallClock;

use common::{cancel, connected, now};
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::provider::{ProviderAdapter, SyncChange, SyncRequest};
use offtray_provider_mock::{DatasetSpec, LARGE_MAX, MockMailServer, MockTime, Persona};

/// Resident set size of this process in KiB, if `ps` is available.
fn rss_kib() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn syncs_100k_messages_without_materialising_rows() {
    let server = MockMailServer::builder()
        .dataset(DatasetSpec::Large {
            persona: Persona::Work,
            count: LARGE_MAX,
        })
        .model(MailboxModel::Folders)
        .time(MockTime::virtual_at(now()))
        .build()
        .unwrap();
    let p = connected(&server).await;
    let rss_before = rss_kib();
    let started = WallClock::now();
    let (mut upserts, mut max_batch, mut batches, mut peak_rss) = (0usize, 0usize, 0usize, 0u64);
    let mut cursor = None;
    loop {
        let batch = p
            .sync(
                SyncRequest {
                    cursor: cursor.clone(),
                    since: None,
                    batch_size: 1000,
                },
                &cancel(),
            )
            .await
            .unwrap();
        max_batch = max_batch.max(batch.changes.len());
        upserts += batch
            .changes
            .iter()
            .filter(|c| matches!(c, SyncChange::MessageUpsert { .. }))
            .count();
        batches += 1;
        if batches % 20 == 0 {
            peak_rss = peak_rss.max(rss_kib().unwrap_or(0));
        }
        cursor = Some(batch.cursor);
        if !batch.more {
            break;
        }
    }
    let elapsed = started.elapsed();
    let rss_after = rss_kib();
    assert_eq!(upserts, 100_000);
    assert!(max_batch <= 1000);
    assert_eq!(
        server.materialized_rows(),
        0,
        "seeded rows must stay derived"
    );
    assert!(server.snapshot().len() < 5000);
    // Spot-check content and keys at both ends.
    let all = server.all_messages();
    assert_eq!(all.len(), 100_000);
    for m in [&all[0], &all[99_999]] {
        let raw = p.fetch_raw(&m.key, &cancel()).await.unwrap();
        assert_eq!(raw.len() as u64, m.size_bytes);
    }
    eprintln!(
        "large: 100000 messages in {batches} batches, {:.2}s, RSS before {:?} KiB, peak sampled {peak_rss} KiB, after {:?} KiB",
        elapsed.as_secs_f64(),
        rss_before,
        rss_after
    );
    if let (Some(before), Some(after)) = (rss_before, rss_after) {
        assert!(
            after.saturating_sub(before) < 256 * 1024,
            "RSS grew by {} KiB during the sync",
            after.saturating_sub(before)
        );
    }
}
