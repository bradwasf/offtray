//! Idle footprint: an adapter parked in IMAP IDLE for several minutes must
//! cost essentially nothing. Ignored by default (it takes minutes):
//!
//! ```sh
//! OFFTRAY_IDLE_SECS=300 cargo test -p offtray-provider-imap --test idle_footprint -- --ignored --nocapture
//! ```
//!
//! Reports the CPU time this test process (Tokio runtime, adapter, TLS)
//! consumed while parked, and asserts that the server saw exactly one IDLE
//! and no other command in that time (no polling, no keepalive traffic
//! below the 25-minute refresh).

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::print_stdout,
    clippy::cast_precision_loss
)]

mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::{Profile, cancel};
use offtray_contracts::provider::{ChangeWait, ProviderAdapter};

/// CPU seconds (user + system) of this process, from `ps`.
fn cpu_seconds() -> f64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "time=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    // [[dd-]hh:]mm:ss[.ff]
    let (days, rest) = text.split_once('-').map_or((0.0, text.as_str()), |(d, r)| {
        (d.parse::<f64>().unwrap_or(0.0), r)
    });
    let parts: Vec<f64> = rest
        .split(':')
        .map(|p| p.parse::<f64>().unwrap_or(0.0))
        .collect();
    let secs = parts.iter().fold(0.0, |acc, p| acc * 60.0 + p);
    days * 86_400.0 + secs
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "takes minutes; run explicitly to measure idle CPU"]
async fn parked_idle_costs_essentially_nothing() {
    let secs: u64 = std::env::var("OFFTRAY_IDLE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(180);
    let h = harness!(Profile::full());
    let adapter = Arc::new(h.connected().await);
    let token = cancel();
    // The first call opens the listener and requests a catch-up sync.
    // The next call parks on that connection.
    assert_eq!(
        adapter.wait_for_changes(&token).await.unwrap(),
        ChangeWait::Changed
    );
    assert_eq!(h.commands("IDLE").await.len(), 0);
    let waiter = {
        let adapter = Arc::clone(&adapter);
        let token = token.clone();
        tokio::spawn(async move { adapter.wait_for_changes(&token).await })
    };
    // Let the IDLE connection settle.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let before_log = h.all_commands().await.len();
    assert_eq!(h.commands("IDLE").await.len(), 1);
    let cpu_before = cpu_seconds();
    let started = Instant::now();
    tokio::time::sleep(Duration::from_secs(secs)).await;
    let wall = started.elapsed().as_secs_f64();
    let cpu = cpu_seconds() - cpu_before;
    let after_log = h.all_commands().await.len();
    assert!(!waiter.is_finished(), "the wait ended without a change");
    // Only the harness's own command-log reads touch the fake; the adapter
    // sent nothing while parked.
    assert_eq!(after_log, before_log, "commands were issued while parked");
    println!(
        "idle footprint: {cpu:.3} s CPU over {wall:.0} s parked ({:.4}% of one core), 1 IDLE, 0 other commands",
        cpu / wall * 100.0
    );
    token.cancel();
    let _ = waiter.await;
    h.finish().await;
}
