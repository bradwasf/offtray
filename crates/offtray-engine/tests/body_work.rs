//! Bounded body work (security review F-10): one computation per message
//! and mode however many opens, abandoned requests add no work, a budget
//! overrun is recorded and not paid again within the cool-down (never by
//! prefetch), other messages stay readable meanwhile, and after the
//! cool-down one open retries so that a benign message that overran on a
//! loaded host recovers (review note I-12). A hook on the worker thread
//! counts jobs and injects the slowness of a pathological message (or of a
//! loaded host); the cool-down runs on the injected clock.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines
)]

mod common;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use common::*;
use offtray_contracts::ApiErrorCode;
use offtray_contracts::capabilities::MailboxModel;
use offtray_contracts::domain::{BodyNotice, BodyState, EmailAddress};
use offtray_contracts::ids::MessageId;
use offtray_contracts::provider::{Clock, ProviderIdentity, ProviderMessageFlags};
use offtray_engine::{BodyStage, BodyWorkHook, OVERRUN_RETRY_AFTER};
use offtray_provider_mock::{CustomDataset, CustomMessage, DatasetSpec, Location};
use tokio::sync::oneshot;

/// Counts jobs per (stage, message) and sleeps for the slow ones.
#[derive(Debug, Default)]
struct Hook {
    counts: Mutex<HashMap<(String, String), usize>>,
    slow: Mutex<HashSet<String>>,
    /// Every parse is slow (prefetch test).
    slow_parse: Mutex<bool>,
    delay: Mutex<Duration>,
    /// Pause a single sanitizer so a concurrent overrun can commit first.
    pause: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

impl BodyWorkHook for Hook {
    fn before(&self, stage: BodyStage, message: &MessageId) {
        let key = (format!("{stage:?}"), message.as_str().to_owned());
        *self.counts.lock().unwrap().entry(key).or_default() += 1;
        if stage == BodyStage::Sanitize {
            let pause = self.pause.lock().unwrap().take();
            if let Some((started, resume)) = pause {
                started.send(()).unwrap();
                resume.blocking_recv().unwrap();
            }
        }
        let slow = match stage {
            BodyStage::Sanitize => self.slow.lock().unwrap().contains(message.as_str()),
            BodyStage::Parse => *self.slow_parse.lock().unwrap(),
        };
        if slow {
            std::thread::sleep(*self.delay.lock().unwrap());
        }
    }
}

impl Hook {
    fn count(&self, stage: &str, m: &MessageId) -> usize {
        self.counts
            .lock()
            .unwrap()
            .get(&(stage.to_owned(), m.as_str().to_owned()))
            .copied()
            .unwrap_or(0)
    }
}

fn raw(subject: &str) -> Vec<u8> {
    format!(
        "From: Sender <sender@example.org>\r\nTo: Owner <owner@example.com>\r\nSubject: {subject}\r\nDate: Mon, 30 Nov 2026 11:00:00 +0000\r\nMessage-ID: <{subject}@example.org>\r\nMIME-Version: 1.0\r\nContent-Type: text/html; charset=utf-8\r\n\r\n<p>{subject} body &amp; text</p>\r\n"
    )
    .into_bytes()
}

fn dataset(subjects: &[&str]) -> CustomDataset {
    CustomDataset {
        owner: EmailAddress {
            name: Some("Owner".to_owned()),
            address: "owner@example.com".to_owned(),
        },
        identities: vec![ProviderIdentity {
            key: "id-owner".to_owned(),
            name: "Owner".to_owned(),
            address: "owner@example.com".to_owned(),
            is_default: true,
            provider_confirmed: true,
        }],
        user_mailboxes: Vec::new(),
        messages: subjects
            .iter()
            .map(|s| CustomMessage {
                raw: raw(s).into(),
                location: Location::Inbox,
                labels: Vec::new(),
                flags: ProviderMessageFlags::default(),
                received_at: T0,
            })
            .collect(),
    }
}

async fn setup(
    hook: &Arc<Hook>,
    budget: Duration,
    subjects: &[&str],
    prefetch: bool,
) -> (Harness, Vec<MessageId>) {
    let h = {
        let hook = Arc::clone(hook);
        Harness::with_options(move |o| {
            o.body_budget = budget;
            o.body_hook = Some(hook);
            if !prefetch {
                o.prefetch_window = Duration::ZERO;
            }
        })
        .await
    };
    h.start().await;
    let server = h.factory.server(
        "bodies",
        DatasetSpec::Custom(Arc::new(dataset(subjects))),
        MailboxModel::Labels,
    );
    let id = h.add_server(server.clone()).await;
    h.synced(&id, &server).await;
    let mut ids = Vec::new();
    for m in server.all_messages() {
        ids.push(h.message_by_key(&id, &m.key).await.unwrap());
    }
    (h, ids)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_opens_share_one_computation() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(800);
    let (h, ids) = setup(&hook, Duration::from_secs(10), &["one"], false).await;
    let m = ids[0].clone();
    hook.slow.lock().unwrap().insert(m.as_str().to_owned());
    let mut calls = Vec::new();
    for _ in 0..8 {
        let e = Arc::clone(&h.engine);
        let m = m.clone();
        calls.push(tokio::spawn(async move { e.message_body(&m, false).await }));
    }
    for c in calls {
        let body = c.await.unwrap().unwrap();
        assert!(body.html.unwrap().contains("one body"));
    }
    assert_eq!(
        hook.count("Sanitize", &m),
        1,
        "eight opens, one sanitizer run"
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_overrun_is_recorded_once_and_not_paid_again_within_the_cool_down() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(1_200);
    let (h, ids) = setup(&hook, Duration::from_millis(300), &["slow", "fast"], false).await;
    let (slow, fast) = (ids[0].clone(), ids[1].clone());
    hook.slow.lock().unwrap().insert(slow.as_str().to_owned());

    // Abandoned requests: each gives up after 50 ms; none adds work.
    for _ in 0..5 {
        let _ = tokio::time::timeout(
            Duration::from_millis(50),
            h.engine.message_body(&slow, false),
        )
        .await;
    }
    // A request that waits the budget gets "not ready" with a retry hint.
    let started = std::time::Instant::now();
    let e = h.engine.message_body(&slow, false).await.unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Unavailable);
    assert!(e.retry_after_seconds.is_some());
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "answered at the budget"
    );

    // Meanwhile another message is readable at once (the overrun gave its
    // worker back).
    let t = std::time::Instant::now();
    let other = h.engine.message_body(&fast, false).await.unwrap();
    assert!(other.html.unwrap().contains("fast body"));
    assert!(
        t.elapsed() < Duration::from_millis(1_000),
        "{:?}",
        t.elapsed()
    );

    // The one computation finishes; from then on the fallback, at once.
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    for _ in 0..5 {
        let body = h.engine.message_body(&slow, false).await.unwrap();
        assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
        assert!(body.html.is_none());
    }
    // Also with remote images allowed: the record is per message.
    let body = h.engine.message_body(&slow, true).await.unwrap();
    assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
    assert_eq!(hook.count("Sanitize", &slow), 1, "the cost was paid once");
    let s = slow.clone();
    let block = h
        .store
        .read(move |rx| rx.messages().render_block(&s))
        .await
        .unwrap();
    assert!(block.is_some(), "recorded persistently");
    // The source is still available for download.
    assert!(!h.engine.message_source(&slow).await.unwrap().is_empty());
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saturated_queue_answers_busy_instead_of_piling_up() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(700);
    let subjects: Vec<String> = (0..24).map(|i| format!("m{i}")).collect();
    let refs: Vec<&str> = subjects.iter().map(String::as_str).collect();
    let (h, ids) = setup(&hook, Duration::from_secs(10), &refs, false).await;
    for m in &ids {
        hook.slow.lock().unwrap().insert(m.as_str().to_owned());
    }
    let mut calls = Vec::new();
    for m in &ids {
        let e = Arc::clone(&h.engine);
        let m = m.clone();
        calls.push(tokio::spawn(async move { e.message_body(&m, false).await }));
    }
    let mut busy = 0;
    for c in calls {
        if let Err(e) = c.await.unwrap() {
            assert_eq!(e.code, ApiErrorCode::Unavailable);
            assert!(e.retry_after_seconds.is_some());
            busy += 1;
        }
    }
    assert!(
        busy > 0,
        "24 distinct opens against 2 workers and a queue of 16"
    );
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn prefetch_obeys_the_budget_and_never_retries_an_overrun() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(900);
    *hook.slow_parse.lock().unwrap() = true;
    let (h, ids) = setup(&hook, Duration::from_millis(250), &["pre"], true).await;
    let m = ids[0].clone();
    // Prefetch parses it once, over budget: recorded, state error.
    let mut state = BodyState::Pending;
    for _ in 0..100 {
        let s = m.clone();
        state = h
            .store
            .read(move |rx| rx.messages().get(&s, None))
            .await
            .unwrap()
            .unwrap()
            .body_state;
        if state == BodyState::Error {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state, BodyState::Error);
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    // More prefetch rounds (new mail wakes it) and opening the message do
    // not parse it again.
    let body = h.engine.message_body(&m, false).await.unwrap();
    assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
    assert_eq!(hook.count("Parse", &m), 1);
    h.engine.stop().await;
}

/// Opens `m` once it overran: waits out the running job and checks the
/// fallback.
async fn overrun_then_fallback(h: &Harness, m: &MessageId) {
    let e = h.engine.message_body(m, false).await.unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Unavailable);
    tokio::time::sleep(Duration::from_millis(1_500)).await;
    let body = h.engine.message_body(m, false).await.unwrap();
    assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
}

async fn block_of(
    h: &Harness,
    m: &MessageId,
) -> Option<offtray_storage::repos::messages::RenderBlock> {
    let s = m.clone();
    h.store
        .read(move |rx| rx.messages().render_block(&s))
        .await
        .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_benign_overrun_recovers_after_the_cool_down() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(1_200);
    let (h, ids) = setup(&hook, Duration::from_millis(300), &["loaded"], false).await;
    let m = ids[0].clone();
    // A loaded host: this sanitize run takes longer than the budget.
    hook.slow.lock().unwrap().insert(m.as_str().to_owned());
    overrun_then_fallback(&h, &m).await;
    let recorded = block_of(&h, &m).await.unwrap();
    assert_eq!(recorded.recorded_at, h.clock.now());

    // The load is gone, but within the cool-down the fallback stays and no
    // work is done.
    hook.slow.lock().unwrap().clear();
    h.clock.advance(
        OVERRUN_RETRY_AFTER
            .checked_sub(Duration::from_secs(1))
            .unwrap(),
    );
    let body = h.engine.message_body(&m, false).await.unwrap();
    assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
    assert_eq!(hook.count("Sanitize", &m), 1);

    // After it, the next open tries again, succeeds and removes the record.
    h.clock.advance(Duration::from_secs(1));
    let body = h.engine.message_body(&m, false).await.unwrap();
    assert_eq!(body.notice, None);
    assert!(body.html.unwrap().contains("loaded body"));
    assert_eq!(hook.count("Sanitize", &m), 2);
    assert_eq!(block_of(&h, &m).await, None);
    // From then on it is an ordinary message (served from the cache).
    let body = h.engine.message_body(&m, false).await.unwrap();
    assert_eq!(body.notice, None);
    assert_eq!(hook.count("Sanitize", &m), 2);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_retry_that_overruns_again_restarts_the_cool_down() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(1_200);
    let (h, ids) = setup(&hook, Duration::from_millis(300), &["hostile"], false).await;
    let m = ids[0].clone();
    hook.slow.lock().unwrap().insert(m.as_str().to_owned());
    overrun_then_fallback(&h, &m).await;
    assert_eq!(hook.count("Sanitize", &m), 1);

    // Past the cool-down the work runs once more and overruns again: the
    // record restarts at the current time.
    h.clock.advance(OVERRUN_RETRY_AFTER);
    overrun_then_fallback(&h, &m).await;
    assert_eq!(hook.count("Sanitize", &m), 2);
    assert_eq!(block_of(&h, &m).await.unwrap().recorded_at, h.clock.now());

    // Within the new cool-down nothing runs, whatever the mode.
    h.clock.advance(OVERRUN_RETRY_AFTER / 2);
    for remote in [false, true, false] {
        let body = h.engine.message_body(&m, remote).await.unwrap();
        assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
    }
    assert_eq!(hook.count("Sanitize", &m), 2, "one job per cool-down");
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_successful_retry_cannot_clear_a_new_overrun_in_the_other_mode() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(1_200);
    let (h, ids) = setup(&hook, Duration::from_millis(300), &["race"], false).await;
    let m = ids[0].clone();
    hook.slow.lock().unwrap().insert(m.as_str().to_owned());
    overrun_then_fallback(&h, &m).await;
    let expired = block_of(&h, &m).await.unwrap();
    hook.slow.lock().unwrap().clear();
    h.clock.advance(OVERRUN_RETRY_AFTER);

    // Hold the remote-images retry after it reads the expired block.
    let (started, running) = oneshot::channel();
    let (resume, paused) = oneshot::channel();
    *hook.pause.lock().unwrap() = Some((started, paused));
    let engine = Arc::clone(&h.engine);
    let id = m.clone();
    let retry = tokio::spawn(async move { engine.message_body(&id, true).await });
    tokio::time::timeout(Duration::from_secs(5), running)
        .await
        .unwrap()
        .unwrap();

    // Commit the same write a second flight makes on overrun, without
    // relying on the order of two nearly simultaneous wall-clock timeouts.
    let id = m.clone();
    assert!(
        h.store
            .transaction(move |tx| {
                tx.messages()
                    .set_render_block(&id, expired.sanitizer_version, expired.stage)
            })
            .await
            .unwrap()
    );
    resume.send(()).unwrap();
    let body = retry.await.unwrap().unwrap();
    assert_eq!(body.notice, None);
    assert!(body.remote_images_loaded);
    assert_eq!(block_of(&h, &m).await.unwrap().recorded_at, h.clock.now());
    for remote in [false, true] {
        let body = h.engine.message_body(&m, remote).await.unwrap();
        assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
        assert!(body.html.is_none());
    }
    assert_eq!(hook.count("Sanitize", &m), 2);
    h.engine.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_parse_overrun_from_prefetch_is_retried_by_an_open_after_the_cool_down() {
    let hook = Arc::new(Hook::default());
    *hook.delay.lock().unwrap() = Duration::from_millis(900);
    *hook.slow_parse.lock().unwrap() = true;
    let (h, ids) = setup(&hook, Duration::from_millis(250), &["parsed"], true).await;
    let m = ids[0].clone();
    eventually("prefetch overran", || {
        let h = &h;
        let m = m.clone();
        async move { block_of(h, &m).await.is_some() }
    })
    .await;
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    *hook.slow_parse.lock().unwrap() = false;
    let body = h.engine.message_body(&m, false).await.unwrap();
    assert_eq!(body.notice, Some(BodyNotice::TooExpensive));
    let headers = h.engine.raw_headers(&m).await.unwrap();
    assert!(headers.headers.contains("Subject: parsed"));
    assert!(!headers.headers.contains("parsed body"));
    assert_eq!(hook.count("Parse", &m), 1);

    h.clock.advance(OVERRUN_RETRY_AFTER);
    let body = h.engine.message_body(&m, false).await.unwrap();
    assert_eq!(body.notice, None);
    assert!(body.html.unwrap().contains("parsed body"));
    assert_eq!(hook.count("Parse", &m), 2);
    assert_eq!(block_of(&h, &m).await, None);
    let s = m.clone();
    let state = h
        .store
        .read(move |rx| rx.messages().get(&s, None))
        .await
        .unwrap()
        .unwrap()
        .body_state;
    assert_eq!(state, BodyState::Ready);
    h.engine.stop().await;
}
