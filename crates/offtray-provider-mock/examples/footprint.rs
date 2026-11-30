//! Measures the mock provider's footprint. Run in release under
//! `/usr/bin/time -l` (macOS) or `/usr/bin/time -v` (Linux) to read the peak
//! resident set size:
//!
//! ```sh
//! cargo build --release -p offtray-provider-mock --example footprint
//! /usr/bin/time -l target/release/examples/footprint demo
//! /usr/bin/time -l target/release/examples/footprint large
//! /usr/bin/time -l target/release/examples/footprint baseline
//! ```
//!
//! `demo` holds both demo personas (personal + labels, work + folders),
//! syncs each completely and fetches every raw message; `large` syncs the
//! 100 000-message dataset; `baseline` only starts the runtime. Prints one
//! line of timings and the current RSS (via `ps`).
#![allow(
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::format_push_string
)]

use std::sync::Arc;
use std::time::Instant as WallClock;

use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::provider::{CancellationToken, ProviderAdapter, SyncRequest};
use offtray_provider_mock::{
    DatasetSpec, MockMailServer, MockProvider, MockTime, Persona, embedded_pack_sizes,
};

fn rss_kib() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .unwrap_or(0)
}

async fn sync_all(p: &MockProvider, fetch: bool) -> (usize, usize) {
    let cancel = CancellationToken::new();
    p.connect(&cancel).await.unwrap();
    let (mut messages, mut bytes) = (0, 0);
    let mut cursor = None;
    loop {
        let batch = p
            .sync(
                SyncRequest {
                    cursor,
                    since: None,
                    batch_size: 1000,
                },
                &cancel,
            )
            .await
            .unwrap();
        for c in &batch.changes {
            if let offtray_contracts::provider::SyncChange::MessageUpsert { message } = c {
                messages += 1;
                if fetch {
                    bytes += p.fetch_raw(&message.key, &cancel).await.unwrap().len();
                }
            }
        }
        cursor = Some(batch.cursor);
        if !batch.more {
            return (messages, bytes);
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "demo".into());
    let started = WallClock::now();
    let time = MockTime::Host(Arc::new(offtray_contracts::provider::SystemClock));
    let mut keep: Vec<Arc<MockMailServer>> = Vec::new();
    let mut report = String::new();
    match mode.as_str() {
        "demo" => {
            for (persona, model) in [
                (Persona::Personal, MailboxModel::Labels),
                (Persona::Work, MailboxModel::Folders),
            ] {
                let server = MockMailServer::builder()
                    .dataset(DatasetSpec::Demo(persona))
                    .model(model)
                    .time(time.clone())
                    .build()
                    .unwrap();
                let p = MockProvider::new(Arc::clone(&server));
                let (n, bytes) = sync_all(&p, true).await;
                report.push_str(&format!(
                    "{persona}/{model:?}: {n} messages, {bytes} raw bytes; "
                ));
                keep.push(server);
            }
        }
        "large" => {
            let server = MockMailServer::builder()
                .dataset(DatasetSpec::Large {
                    persona: Persona::Work,
                    count: 100_000,
                })
                .model(MailboxModel::Folders)
                .time(time.clone())
                .build()
                .unwrap();
            let p = MockProvider::new(Arc::clone(&server));
            let (n, _) = sync_all(&p, false).await;
            report.push_str(&format!(
                "large: {n} messages, {} materialized rows; ",
                server.materialized_rows()
            ));
            keep.push(server);
        }
        _ => report.push_str("baseline; "),
    }
    let sizes = embedded_pack_sizes();
    println!(
        "{report}elapsed {:.3}s, rss now {} KiB, embedded packs: {} bytes compressed ({} source JSON, {} inflated)",
        started.elapsed().as_secs_f64(),
        rss_kib(),
        sizes.compressed,
        sizes.source_json,
        sizes.inflated
    );
    drop(keep);
}
