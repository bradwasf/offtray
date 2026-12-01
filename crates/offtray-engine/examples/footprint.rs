//! Footprint of the engine with production settings: the system clock,
//! Tokio timers, default `EngineOptions`, the real `mock` provider factory
//! (demo personas and the generated `large` dataset), an encrypted store in
//! a temporary directory.
//!
//! ```sh
//! cargo build --release -p offtray-engine --example footprint
//! /usr/bin/time -l target/release/examples/footprint demo       # two demo accounts
//! /usr/bin/time -l target/release/examples/footprint large10k   # one 10 000-message account
//! /usr/bin/time -l target/release/examples/footprint large100k  # one 100 000-message account
//! ```
//!
//! Each scenario creates its accounts, waits until every account is synced
//! (initial window, then the history backfill: coverage complete) and the
//! body prefetch is done, then stays idle for `FOOTPRINT_IDLE_SECS` (default
//! 300) and reports: sync time, resident memory (sampled with `ps`) before,
//! at peak during sync and after the idle period, CPU time used while idle,
//! the engine's timer wake-ups while idle and, on macOS, the process's idle
//! wake-ups reported by `top`.
#![allow(
    // A measurement tool: it prints, and stops on any failure.
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant as Wall};

use offtray_contracts::Instant;
use offtray_contracts::api::{CreateAccountRequest, MockAccountRequest, MockDataset};
use offtray_contracts::domain::SyncPhase;
use offtray_contracts::provider::{Clock, ProviderFactory, SystemClock};
use offtray_engine::{EngineDeps, EngineOptions, MailEngine, Timer, TokioTimer, build_engine};
use offtray_provider_mock::{MockFactoryOptions, MockProviderFactory};
use offtray_security::secret_store::{MemorySecretStore, SecretStore};
use offtray_storage::{OpenOptions, Store, StoreKeys};

/// Counts the engine's timers that fired.
#[derive(Debug)]
struct CountingTimer {
    inner: TokioTimer,
    fired: Arc<AtomicU64>,
}

impl Timer for CountingTimer {
    fn sleep_until(&self, deadline: Instant) -> offtray_engine::time::Sleep {
        let sleep = self.inner.sleep_until(deadline);
        let fired = Arc::clone(&self.fired);
        Box::pin(async move {
            sleep.await;
            fired.fetch_add(1, Ordering::Relaxed);
        })
    }
}

fn ps(field: &str) -> String {
    let out = std::process::Command::new("ps")
        .args([
            "-o",
            &format!("{field}="),
            "-p",
            &std::process::id().to_string(),
        ])
        .output()
        .expect("ps");
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn rss_mib() -> f64 {
    ps("rss").parse::<f64>().unwrap_or(0.0) / 1024.0
}

/// CPU time (user + system) of this process, from `ps` (`[dd-]hh:mm:ss.ss`).
fn cpu_secs() -> f64 {
    let t = ps("time");
    let mut secs = 0.0;
    for part in t.split(':') {
        secs = secs * 60.0 + part.parse::<f64>().unwrap_or(0.0);
    }
    secs
}

/// macOS: idle wake-ups of this process during the next `secs` seconds
/// (the second of two `top` samples); `None` elsewhere.
fn idle_wakeups_over(secs: u64) -> Option<u64> {
    let out = std::process::Command::new("top")
        .args([
            "-l",
            "2",
            "-s",
            &secs.to_string(),
            "-pid",
            &std::process::id().to_string(),
            "-stats",
            "idlew",
        ])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .last()?
        .trim()
        .parse()
        .ok()
}

async fn all_synced(engine: &dyn MailEngine, n: usize) -> bool {
    let accounts = engine.list_accounts().await.unwrap();
    accounts.len() == n
        && accounts
            .iter()
            .all(|a| a.sync.phase == SyncPhase::Idle && a.sync.coverage.complete)
}

async fn prefetch_done(store: &Store, clock: &dyn Clock) -> bool {
    let since = clock
        .now()
        .checked_sub(EngineOptions::default().prefetch_window)
        .unwrap();
    let max = EngineOptions::default().prefetch_max_bytes;
    store
        .read(move |rx| {
            for a in rx.accounts().list()? {
                if !rx
                    .messages()
                    .pending_bodies(&a.id, since, max, 1)?
                    .is_empty()
                {
                    return Ok::<_, offtray_storage::StorageError>(false);
                }
            }
            Ok(true)
        })
        .await
        .unwrap()
}

#[tokio::main]
async fn main() {
    let scenario = std::env::args().nth(1).unwrap_or_else(|| "demo".to_owned());
    let idle_secs: u64 = std::env::var("FOOTPRINT_IDLE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(300);
    let (accounts, dataset, large_count) = match scenario.as_str() {
        "demo" => (2, MockDataset::Demo, 10_000),
        "large10k" => (1, MockDataset::Large, 10_000),
        "large100k" => (1, MockDataset::Large, 100_000),
        other => panic!("unknown scenario {other}: demo | large10k | large100k"),
    };
    let rss_start = rss_mib();
    let dir = tempfile::tempdir().unwrap();
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let store = Store::open(
        OpenOptions::new(dir.path().join("data"), StoreKeys::generate().unwrap())
            .clock(Arc::clone(&clock)),
    )
    .await
    .unwrap();
    let fired = Arc::new(AtomicU64::new(0));
    let timer: Arc<dyn Timer> = Arc::new(CountingTimer {
        inner: TokioTimer::new(Arc::clone(&clock)),
        fired: Arc::clone(&fired),
    });
    let factory: Arc<dyn ProviderFactory> =
        Arc::new(MockProviderFactory::new(MockFactoryOptions {
            large_count,
            ..MockFactoryOptions::default()
        }));
    let secrets: Arc<dyn SecretStore> = Arc::new(MemorySecretStore::new());
    let engine = build_engine(EngineDeps {
        store: store.clone(),
        secrets,
        providers: vec![factory],
        clock: Arc::clone(&clock),
        options: EngineOptions {
            timer: Some(timer),
            ..EngineOptions::default()
        },
    });
    engine.start().await.unwrap();

    // Peak RSS while syncing, sampled every 100 ms.
    let peak = Arc::new(AtomicU64::new(0));
    let sampling = Arc::new(AtomicBool::new(true));
    let sampler = {
        let (peak, sampling) = (Arc::clone(&peak), Arc::clone(&sampling));
        std::thread::spawn(move || {
            while sampling.load(Ordering::Relaxed) {
                let kib = (rss_mib() * 1024.0) as u64;
                peak.fetch_max(kib, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(100));
            }
        })
    };
    let started = Wall::now();
    for _ in 0..accounts {
        engine
            .create_account(CreateAccountRequest::Mock(MockAccountRequest {
                display_name: None,
                dataset,
            }))
            .await
            .unwrap();
    }
    while !all_synced(engine.as_ref(), accounts).await {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let synced_after = started.elapsed();
    while !prefetch_done(&store, clock.as_ref()).await {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let prefetched_after = started.elapsed();
    sampling.store(false, Ordering::Relaxed);
    sampler.join().unwrap();
    let messages: u64 = engine
        .list_accounts()
        .await
        .unwrap()
        .iter()
        .map(|a| a.sync.coverage.message_count)
        .sum();
    let disk = store.disk_usage().await.unwrap();

    // Idle.
    tokio::time::sleep(Duration::from_secs(2)).await;
    let rss_idle_start = rss_mib();
    let cpu0 = cpu_secs();
    let fired0 = fired.load(Ordering::Relaxed);
    let idle_started = Wall::now();
    // The last minute of the idle period is also observed by `top`.
    let window = idle_secs.min(60);
    tokio::time::sleep(Duration::from_secs(idle_secs - window)).await;
    let top = tokio::task::spawn_blocking(move || idle_wakeups_over(window))
        .await
        .unwrap();
    let idle = idle_started.elapsed().as_secs_f64();
    let cpu = cpu_secs() - cpu0;
    let fired_idle = fired.load(Ordering::Relaxed) - fired0;
    let wakeups = top.map_or_else(
        || "n/a".to_owned(),
        |n| {
            format!(
                "{n} in the last {window} s ({:.2}/s)",
                n as f64 / window as f64
            )
        },
    );
    let rss_idle_end = rss_mib();
    engine.stop().await;

    println!("scenario            {scenario}");
    println!("accounts            {accounts} ({messages} messages held locally)");
    println!(
        "sync time           {:.2} s (bodies prefetched after {:.2} s)",
        synced_after.as_secs_f64(),
        prefetched_after.as_secs_f64()
    );
    println!("database on disk    {:.1} MiB", disk_mib(&disk));
    println!("rss at start        {rss_start:.1} MiB");
    println!(
        "rss peak (sampled)  {:.1} MiB",
        peak.load(Ordering::Relaxed) as f64 / 1024.0
    );
    println!(
        "rss idle            {rss_idle_start:.1} MiB -> {rss_idle_end:.1} MiB after {idle:.0} s"
    );
    println!(
        "idle cpu            {cpu:.3} s over {idle:.0} s ({:.4} %)",
        cpu / idle * 100.0
    );
    println!("engine timers fired while idle  {fired_idle}");
    println!("process idle wake-ups (top)     {wakeups}");
}

fn disk_mib(d: &offtray_storage::DiskUsage) -> f64 {
    (d.database_bytes + d.wal_bytes + d.shm_bytes + d.blob_bytes) as f64 / (1024.0 * 1024.0)
}
