//! Storage benchmark (not a test). Loads synthetic messages into a fresh
//! encrypted store in a temporary directory and reports latency percentiles
//! of the hot read paths, measured through the async API (including the hop
//! to the blocking pool), plus resident memory and on-disk sizes. The
//! workload mirrors the legacy TypeScript benchmark (same PRNG, vocabulary
//! and distributions) so the numbers are comparable.
//!
//! ```sh
//! cargo run --release -p offtray-storage --example bench            # 100 000 messages
//! BENCH_MESSAGES=20000 cargo run --release -p offtray-storage --example bench
//! ```
//!
//! All data is generated here; nothing leaves the machine.
#![allow(
    clippy::print_stdout,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::too_many_lines
)]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant as StdInstant};

use offtray_contracts::api::{ConversationListQuery, ViewId};
use offtray_contracts::capabilities::{
    IncrementalSync, MailboxModel, ProviderCapabilities, ProviderKind,
};
use offtray_contracts::domain::{EmailAddress, MailboxKind, MailboxRole};
use offtray_contracts::ids::{AccountId, Cursor, Instant};
use offtray_contracts::provider::{
    ProviderMailbox, ProviderMessage, ProviderMessageFlags, ProviderMessageHeaders, SyncChange,
};
use offtray_contracts::search::SearchFilter;
use offtray_storage::repos::accounts::NewAccount;
use offtray_storage::repos::messages::BodyInput;
use offtray_storage::{BlobKind, CheckpointMode, OpenOptions, StorageError, Store, StoreKeys};

/// Messages per sync batch.
const BATCH: usize = 2000;

const WORDS: &str = "meeting project report invoice schedule update review budget design release \
travel lunch weekend contract proposal deadline summary feedback agenda notes \
quarter figures launch planning hiring offer team status question answer \
document draft final version approve request support ticket order shipping \
delivery receipt payment account access security reminder event calendar";

/// mulberry32, as in the legacy benchmark.
struct Rng(u32);
impl Rng {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_add(0x6d2b_79f5);
        let mut t = self.0;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 0x3d));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }
    fn below(&mut self, n: usize) -> usize {
        ((self.next() * n as f64) as usize).min(n - 1)
    }
    fn pick<'a>(&mut self, xs: &'a [String]) -> &'a str {
        &xs[self.below(xs.len())]
    }
}

/// Resident set size of this process in KiB: (current, peak if known).
fn rss_kib() -> (u64, Option<u64>) {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        let field = |name: &str| {
            status
                .lines()
                .find(|l| l.starts_with(name))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse::<u64>().ok())
        };
        return (field("VmRSS:").unwrap_or(0), field("VmHWM:"));
    }
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok();
    let rss = out
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0);
    (rss, None)
}

fn mib(kib: u64) -> f64 {
    (kib as f64 / 1024.0 * 10.0).round() / 10.0
}

async fn measure<F, Fut>(iterations: usize, mut f: F) -> (f64, f64, f64)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    for _ in 0..5 {
        f().await; // warm statement caches
    }
    let mut samples = Vec::with_capacity(iterations);
    for _ in 0..iterations {
        let t = StdInstant::now();
        f().await;
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    samples.sort_by(f64::total_cmp);
    let p = |q: f64| samples[((q * samples.len() as f64) as usize).min(samples.len() - 1)];
    let r = |v: f64| (v * 100.0).round() / 100.0;
    (r(p(0.5)), r(p(0.95)), r(*samples.last().unwrap()))
}

fn caps() -> ProviderCapabilities {
    ProviderCapabilities {
        mailbox_model: MailboxModel::Labels,
        native_threads: true,
        archive: true,
        trash: true,
        spam: true,
        r#move: true,
        copy: false,
        star: true,
        server_drafts: true,
        server_search: false,
        push: false,
        automatic_sent_copy: true,
        create_mailbox: true,
        send_as: true,
        incremental_sync: IncrementalSync::History,
    }
}

fn filter(text: &[&str]) -> SearchFilter {
    SearchFilter {
        text: text.iter().map(|s| (*s).to_owned()).collect(),
        ..SearchFilter::default()
    }
}

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> Result<(), StorageError> {
    let total: usize = std::env::var("BENCH_MESSAGES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(100_000);
    let iterations = 200;
    let words: Vec<String> = WORDS.split_whitespace().map(str::to_owned).collect();
    let people: Vec<String> = (0..400).map(|i| format!("person{i}")).collect();
    let rare: Vec<String> = (0..3000).map(|i| format!("term{i}x")).collect();
    let mut rng = Rng(42);

    let (rss_start, _) = rss_kib();
    let dir = tempfile::tempdir().map_err(StorageError::Io)?;
    let data = dir.path().join("data");
    let store = Store::open(OpenOptions::new(&data, StoreKeys::generate()?)).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let (rss_open_idle, _) = rss_kib();

    // Peak sampler (macOS has no VmHWM; Linux reports it directly).
    let peak = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let sampler = {
        let (peak, stop) = (Arc::clone(&peak), Arc::clone(&stop));
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                peak.fetch_max(rss_kib().0, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(50));
            }
        })
    };

    let accounts: Vec<AccountId> = store
        .transaction(|tx| {
            let mut out = Vec::new();
            for name in ["bench-a", "bench-b"] {
                let a = tx.accounts().create(NewAccount {
                    provider: ProviderKind::Mock,
                    preset_id: None,
                    display_name: name.into(),
                    email_address: format!("{name}@example.com"),
                    color_index: 0,
                    config: serde_json::json!({}),
                    capabilities: caps(),
                })?;
                for role in [
                    MailboxRole::Inbox,
                    MailboxRole::Sent,
                    MailboxRole::Drafts,
                    MailboxRole::Trash,
                    MailboxRole::Junk,
                ] {
                    let key = serde_json::to_value(role)
                        .unwrap()
                        .as_str()
                        .unwrap()
                        .to_uppercase();
                    tx.mailboxes().upsert(
                        &a.id,
                        &ProviderMailbox {
                            key: key.clone(),
                            kind: MailboxKind::Label,
                            role: Some(role),
                            name: key.clone(),
                            path: vec![key],
                            parent_key: None,
                            selectable: true,
                        },
                    )?;
                }
                out.push(a.id);
            }
            Ok::<_, StorageError>(out)
        })
        .await?;

    // Generate the workload deterministically, then load it through
    // `commit_sync_batch` (changes and cursor in one transaction per batch).
    let start = 1_577_836_800_000i64; // 2020-01-01
    let span = 1_767_225_600_000i64 - start; // to 2026-01-01
    let sentence = |rng: &mut Rng, n: usize| -> String {
        (0..n)
            .map(|_| rng.pick(&words).to_owned())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut thread = 0usize;
    let mut thread_left = 0usize;
    let mut thread_account = 0usize;
    let mut thread_subject = String::new();
    let load_start = StdInstant::now();
    let mut done = 0usize;
    let mut batches = 0usize;
    while done < total {
        let mut batch: Vec<(usize, ProviderMessage, String)> = Vec::with_capacity(BATCH);
        while batch.len() < BATCH && done < total {
            if thread_left == 0 {
                thread += 1;
                thread_left = 1 + rng.below(5);
                thread_account = rng.below(accounts.len());
                let n = 3 + rng.below(4);
                thread_subject = format!("{} {thread}", sentence(&mut rng, n));
            }
            thread_left -= 1;
            let r = rng.next();
            let boxes: Vec<String> = if r < 0.12 {
                vec!["INBOX".into()]
            } else if r < 0.2 {
                vec!["SENT".into()]
            } else if r < 0.22 {
                vec!["TRASH".into()]
            } else if r < 0.24 {
                vec!["JUNK".into()]
            } else {
                Vec::new()
            };
            let from = rng.pick(&people).to_owned();
            let seen = rng.next() > 0.15;
            let flagged = rng.next() < 0.03;
            let received = start
                + ((done as f64 / total as f64) * span as f64) as i64
                + (rng.next() * 60_000.0) as i64;
            let size = 2000 + rng.below(50_000) as u64;
            let to = rng.pick(&people).to_owned();
            let snippet = sentence(&mut rng, 12);
            let has_att = rng.next() < 0.1;
            let body_len = 60 + rng.below(140);
            let mut body = sentence(&mut rng, body_len);
            for _ in 0..5 {
                body.push(' ');
                body.push_str(rng.pick(&rare));
            }
            body.push_str(" ref");
            body.push_str(&done.to_string());
            body.push('x');
            let m = ProviderMessage {
                key: format!("m{done}"),
                thread_key: Some(format!("t{thread}")),
                mailbox_keys: boxes,
                flags: ProviderMessageFlags {
                    seen,
                    flagged,
                    answered: false,
                    draft: false,
                },
                received_at: Instant::from_millis(received).unwrap(),
                size_bytes: size,
                headers: ProviderMessageHeaders {
                    message_id: Some(format!("<m{done}@bench.example.com>")),
                    in_reply_to: None,
                    references: Vec::new(),
                    subject: thread_subject.clone(),
                    date: None,
                    from: vec![EmailAddress {
                        name: Some(format!("Person {from}")),
                        address: format!("{from}@example.com"),
                    }],
                    to: vec![EmailAddress {
                        name: None,
                        address: format!("{to}@example.org"),
                    }],
                    cc: Vec::new(),
                    bcc: Vec::new(),
                    reply_to: Vec::new(),
                    ..ProviderMessageHeaders::default()
                },
                snippet: Some(snippet),
                has_attachments: Some(has_att),
            };
            batch.push((thread_account, m, body));
            done += 1;
        }
        batches += 1;
        // One batch per account per commit, as a sync worker would.
        for (ai, acct) in accounts.iter().enumerate() {
            let mine: Vec<(ProviderMessage, String)> = batch
                .iter()
                .filter(|(a, _, _)| *a == ai)
                .map(|(_, m, b)| (m.clone(), b.clone()))
                .collect();
            let account = acct.clone();
            store
                .commit_sync_batch(acct.clone(), format!("cursor-{batches}"), None, move |tx| {
                    for (m, body) in mine {
                        let r = tx.sync().apply(
                            &account,
                            &SyncChange::MessageUpsert {
                                message: Box::new(m),
                            },
                        )?;
                        if let offtray_storage::repos::sync::AppliedChange::MessageUpserted(r) = r {
                            tx.messages().put_body(
                                &r.message_id,
                                &BodyInput {
                                    text: Some(body),
                                    ..BodyInput::default()
                                },
                                None,
                            )?;
                        }
                    }
                    Ok::<_, StorageError>(())
                })
                .await?;
        }
    }
    let load_secs = load_start.elapsed().as_secs_f64();
    store.checkpoint(CheckpointMode::Truncate).await?;

    // Blobs. (a) 2 000 raw messages of 4-64 KiB, sealed and registered in
    // transactions of 100 (as a sync worker would store them with a batch);
    // (b) 20 attachments of 2 MiB through the streaming writer, each its own
    // commit. Every file is fsynced (F_FULLFSYNC on macOS) before it is
    // registered.
    let pattern: Vec<u8> = (0..65_536u32)
        .map(|x| (x.wrapping_mul(0x9E37_79B1) >> 24) as u8)
        .collect();
    let small_start = StdInstant::now();
    let mut small_bytes = 0u64;
    let mut blob_ids = Vec::new();
    for group in 0..20usize {
        let mut sealed = Vec::new();
        for i in 0..100usize {
            let size = 4096 + rng.below(60 * 1024);
            let data: Vec<u8> = pattern.iter().cycle().take(size).copied().collect();
            sealed.push(
                store
                    .seal_blob(
                        Some(accounts[(group + i) % 2].clone()),
                        BlobKind::RawMessage,
                        data,
                    )
                    .await?,
            );
        }
        let infos = store
            .transaction(move |tx| {
                sealed
                    .iter()
                    .map(|s| tx.blobs().register_sealed(s))
                    .collect::<Result<Vec<_>, _>>()
            })
            .await?;
        for info in infos {
            small_bytes += info.size_bytes;
            blob_ids.push(info.id);
        }
    }
    let small_secs = small_start.elapsed().as_secs_f64();
    let large_start = StdInstant::now();
    for i in 0..20usize {
        let mut w = store
            .blob_writer(Some(accounts[i % 2].clone()), BlobKind::Attachment)
            .await?;
        for _ in 0..32 {
            w.write(&pattern).await?;
        }
        let info = w.finish().await?;
        blob_ids.push(info.id);
    }
    let large_secs = large_start.elapsed().as_secs_f64();
    let read_start = StdInstant::now();
    let mut read_back = 0u64;
    for id in blob_ids.iter().rev().take(20) {
        let mut r = store.open_blob(id).await?;
        while let Some(c) = r.next_chunk().await? {
            read_back += c.len() as u64;
        }
    }
    let blob_read_secs = read_start.elapsed().as_secs_f64();

    stop.store(true, Ordering::Relaxed);
    sampler.join().unwrap();
    let peak_load = peak.load(Ordering::Relaxed);

    // Deep cursor: 10 pages into the unified inbox.
    let inbox = |cursor: Option<Cursor>, account: Option<AccountId>| ConversationListQuery {
        view: Some(ViewId::Inbox),
        account_id: account,
        cursor,
        limit: 50,
        ..ConversationListQuery::default()
    };
    let mut deep: Option<Cursor> = None;
    for _ in 0..10 {
        deep = store
            .list_conversations(inbox(deep, None))
            .await?
            .next_cursor;
    }

    let s = &store;
    let search = |f: SearchFilter| async move {
        s.read(move |rx| rx.search().search(&f, None, None, 30))
            .await
            .unwrap()
    };
    let sizes = [
        (
            "searchCommonWord",
            search(filter(&["invoice"])).await.items.len(),
        ),
        (
            "searchLongTailWord",
            search(filter(&["term123x"])).await.items.len(),
        ),
        (
            "searchUniqueOldToken",
            search(filter(&["ref500x"])).await.items.len(),
        ),
        (
            "searchFrom",
            search(SearchFilter {
                from: vec!["person17@example.com".into()],
                ..SearchFilter::default()
            })
            .await
            .items
            .len(),
        ),
    ];

    let mut ms: Vec<(&str, (f64, f64, f64))> = Vec::new();
    ms.push((
        "inboxFirstPage50",
        measure(iterations, || async {
            s.list_conversations(inbox(None, None)).await.unwrap();
        })
        .await,
    ));
    let d = deep.clone();
    ms.push((
        "inboxPage11_50",
        measure(iterations, || {
            let d = d.clone();
            async move {
                s.list_conversations(inbox(d, None)).await.unwrap();
            }
        })
        .await,
    ));
    let a0 = accounts[0].clone();
    ms.push((
        "inboxOneAccountFirstPage50",
        measure(iterations, || {
            let a = a0.clone();
            async move {
                s.list_conversations(inbox(None, Some(a))).await.unwrap();
            }
        })
        .await,
    ));
    ms.push((
        "doneFirstPage50",
        measure(iterations, || async {
            s.list_conversations(ConversationListQuery {
                view: Some(ViewId::Done),
                limit: 50,
                ..ConversationListQuery::default()
            })
            .await
            .unwrap();
        })
        .await,
    ));
    ms.push((
        "viewCounts",
        measure(50, || async {
            s.view_counts().await.unwrap();
        })
        .await,
    ));
    ms.push((
        "searchCoverage",
        measure(50, || async {
            s.read(|rx| rx.search().coverage(None)).await.unwrap();
        })
        .await,
    ));
    ms.push((
        "syncStateOneAccount",
        measure(50, || {
            let a = a0.clone();
            async move {
                s.read(move |rx| rx.sync().state(&a)).await.unwrap();
            }
        })
        .await,
    ));
    for (name, term) in [
        ("searchPageUniqueWithCoverage", "ref500x"),
        ("searchPageCommonWithCoverage", "invoice"),
    ] {
        ms.push((
            name,
            measure(50, || async move {
                s.read(move |rx| {
                    let page = rx.search().search(&filter(&[term]), None, None, 30)?;
                    let coverage = rx.search().coverage(None)?;
                    Ok::<_, StorageError>((page, coverage))
                })
                .await
                .unwrap();
            })
            .await,
        ));
    }
    for (name, f) in [
        ("searchCommonWord30", filter(&["invoice"])),
        ("searchLongTailWord30", filter(&["term123x"])),
        ("searchUniqueOldToken30", filter(&["ref500x"])),
        ("searchTwoWords30", filter(&["budget", "review"])),
        (
            "searchFromFilter30",
            SearchFilter {
                from: vec!["person17@example.com".into()],
                ..SearchFilter::default()
            },
        ),
        (
            "searchUnreadOnly30",
            SearchFilter {
                unread: Some(true),
                ..SearchFilter::default()
            },
        ),
    ] {
        let n = if name == "searchUnreadOnly30" {
            50
        } else {
            iterations
        };
        ms.push((
            name,
            measure(n, || {
                let f = f.clone();
                async move {
                    search(f).await;
                }
            })
            .await,
        ));
    }
    let suggest_ms = measure(iterations, || async {
        s.read(|rx| rx.correspondents().suggest("person1", None, 8))
            .await
            .unwrap();
    })
    .await;
    ms.push(("recipientSuggest8", suggest_ms));
    let (rss_after_queries, hwm) = rss_kib();
    let peak_all = peak_load.max(rss_after_queries).max(hwm.unwrap_or(0));

    // Idle: nothing runs; blocking-pool threads exit after 10 s.
    tokio::time::sleep(Duration::from_secs(12)).await;
    let (rss_idle, _) = rss_kib();
    store.release_memory().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (rss_released, _) = rss_kib();
    let usage = store.disk_usage().await?;
    let counts = store.view_counts().await?;
    store.close().await?;

    println!("offtray-storage benchmark");
    println!(
        "  messages {total}, conversations {thread}, sync batches {}",
        batches * accounts.len()
    );
    println!(
        "  load {load_secs:.1} s ({:.0} messages/s, bodies included, fsync per batch)",
        total as f64 / load_secs
    );
    println!(
        "  view counts: unified inbox {} unread, totals {:?}",
        counts.unified[&ViewId::Inbox],
        counts.totals
    );
    println!("  result sizes: {sizes:?}");
    println!("  latency ms (p50 / p95 / max), through the async API:");
    for (name, (p50, p95, max)) in &ms {
        println!("    {name:<28} {p50:>8.2} {p95:>8.2} {max:>8.2}");
    }
    println!(
        "  blobs: 2000 raw messages ({:.1} MiB) sealed + registered in 20 transactions: {:.2} ms per blob; \
         20 x 2 MiB streamed, each its own commit: {:.0} MiB/s; read {:.1} MiB back at {:.0} MiB/s",
        small_bytes as f64 / 1_048_576.0,
        small_secs * 1000.0 / 2000.0,
        40.0 / large_secs,
        read_back as f64 / 1_048_576.0,
        read_back as f64 / 1_048_576.0 / blob_read_secs
    );
    println!(
        "  disk: database {:.1} MiB, WAL {:.1} MiB, shm {:.1} MiB, blob files {} = {:.1} MiB",
        usage.database_bytes as f64 / 1_048_576.0,
        usage.wal_bytes as f64 / 1_048_576.0,
        usage.shm_bytes as f64 / 1_048_576.0,
        usage.blob_files,
        usage.blob_bytes as f64 / 1_048_576.0
    );
    println!(
        "  resident memory MiB: process start {}, store open + idle {}, peak during load/queries {}, after queries {}, \
         idle 12 s later {}, after release_memory {}",
        mib(rss_start),
        mib(rss_open_idle),
        mib(peak_all),
        mib(rss_after_queries),
        mib(rss_idle),
        mib(rss_released)
    );
    Ok(())
}
