//! Bounding the CPU that message bodies can cost (security review F-10).
//!
//! Parsing and sanitizing run on blocking threads that cannot be cancelled,
//! and a hostile message can make one run take minutes. This module makes
//! that cost bounded and paid at most once per message:
//!
//! - **Single flight.** Opening a message (per message and remote-images
//!   mode) runs one computation in a task of its own; concurrent and
//!   repeated opens wait for the same one, and a request that gives up does
//!   not cancel it or start another. A failure is remembered for
//!   [`FAILURE_TTL`], so a message that fails cannot be re-triggered in a
//!   tight loop.
//! - **A small worker pool.** Parse and sanitize work holds one of
//!   `EngineOptions::body_workers` permits (blocking threads, which the
//!   server runs at utility priority). At most `body_queue` jobs wait; beyond
//!   that the request is answered `unavailable` with a retry hint instead of
//!   piling up work. Background prefetch may use one worker only, so opening
//!   a message always has a worker of its own.
//! - **A wall-clock budget.** A request waits at most `body_budget`. A job
//!   that runs longer is allowed to finish (it cannot be stopped), once: the
//!   message is recorded as too expensive for this sanitizer version
//!   (storage `render_blocks`, persistent), every open in the next
//!   [`OVERRUN_RETRY_AFTER`] answers a plain-text fallback at once, and
//!   prefetch never retries it. An overrun job gives its worker back while
//!   another overrun slot is free, so one pathological message never
//!   monopolises the pool.
//! - **Retry after a cool-down.** The budget is wall-clock time, so a benign
//!   message on a loaded or throttled host can overrun too (review note
//!   I-12). The record therefore expires (measured on the injected clock):
//!   an open after [`OVERRUN_RETRY_AFTER`] runs the work again under the
//!   same budget, through the same single flight. Success removes the
//!   record; another overrun restarts the cool-down at once. A hostile
//!   message thus costs at most one budget-overrunning job per cool-down and
//!   remote-images mode, and only when the owner opens it. Thread CPU time would
//!   tell load from cost directly, but the standard library does not expose
//!   it and reading it needs `unsafe` or a new dependency.

use std::collections::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use offtray_contracts::ApiErrorCode;
use offtray_contracts::domain::MessageBody;
use offtray_contracts::ids::MessageId;
use offtray_storage::repos::messages::RenderStage;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};

use crate::api::EngineError;
use crate::shared::Shared;

/// How long a failed computation is remembered (not re-run).
pub const FAILURE_TTL: Duration = Duration::from_secs(30);
/// How long a message recorded as too expensive is shown as its fallback
/// before one open may try again (review note I-12; see the module docs).
pub const OVERRUN_RETRY_AFTER: Duration = Duration::from_hours(1);
/// Retry hint when the pool is saturated or a body is not ready yet.
pub const RETRY_AFTER_SECS: u64 = 5;

/// Which kind of body work a job is (for the test hook and the record).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyStage {
    Parse,
    Sanitize,
}

impl From<BodyStage> for RenderStage {
    fn from(s: BodyStage) -> Self {
        match s {
            BodyStage::Parse => Self::Parse,
            BodyStage::Sanitize => Self::Sanitize,
        }
    }
}

/// Test seam: called on the worker thread before each parse or sanitize
/// job (tests count jobs and inject delays). Never set in production.
pub trait BodyWorkHook: Send + Sync + fmt::Debug {
    fn before(&self, stage: BodyStage, message: &MessageId);
}

/// What a bounded job produced.
pub(crate) enum Job<T> {
    Done(T),
    /// Exceeded the budget; recorded as too expensive. The result (if any)
    /// is discarded.
    Overrun,
}

type FlightKey = (MessageId, bool);
type FlightResult = Arc<Result<MessageBody, EngineError>>;

enum Flight {
    Running(watch::Receiver<Option<FlightResult>>),
    Failed(std::time::Instant, EngineError),
}

/// See the module docs.
pub(crate) struct BodyWork {
    workers: Arc<Semaphore>,
    prefetch_lane: Arc<Semaphore>,
    overrun: Arc<Semaphore>,
    waiting: AtomicUsize,
    queue: usize,
    flights: Mutex<HashMap<FlightKey, Flight>>,
}

impl fmt::Debug for BodyWork {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BodyWork")
            .field("queue", &self.queue)
            .finish_non_exhaustive()
    }
}

pub(crate) fn busy() -> EngineError {
    let mut e = EngineError::new(
        ApiErrorCode::Unavailable,
        "The server is busy preparing messages. Try again in a moment.",
    );
    e.retry_after_seconds = Some(RETRY_AFTER_SECS);
    e
}

fn not_ready() -> EngineError {
    let mut e = EngineError::new(
        ApiErrorCode::Unavailable,
        "This message is still being prepared. Try again in a moment.",
    );
    e.retry_after_seconds = Some(RETRY_AFTER_SECS);
    e
}

impl BodyWork {
    pub(crate) fn new(workers: usize, queue: usize) -> Self {
        let workers = workers.max(1);
        Self {
            workers: Arc::new(Semaphore::new(workers)),
            prefetch_lane: Arc::new(Semaphore::new(1)),
            overrun: Arc::new(Semaphore::new(workers)),
            waiting: AtomicUsize::new(0),
            queue: queue.max(1),
            flights: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<FlightKey, Flight>> {
        self.flights.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for a worker (bounded queue). Prefetch first takes the single
    /// prefetch lane.
    async fn permit(
        &self,
        prefetch: bool,
    ) -> Result<(OwnedSemaphorePermit, Option<OwnedSemaphorePermit>), EngineError> {
        if self.waiting.fetch_add(1, Ordering::SeqCst) >= self.queue {
            self.waiting.fetch_sub(1, Ordering::SeqCst);
            tracing::warn!(event = "body_work_queue_full");
            return Err(busy());
        }
        let lane = if prefetch {
            Arc::clone(&self.prefetch_lane).acquire_owned().await.ok()
        } else {
            None
        };
        let worker = Arc::clone(&self.workers).acquire_owned().await;
        self.waiting.fetch_sub(1, Ordering::SeqCst);
        let worker = worker.map_err(|_| busy())?;
        Ok((worker, lane))
    }

    /// Runs `f` on a blocking worker under the budget. On an overrun the job
    /// still finishes once; the message is recorded as too expensive.
    pub(crate) async fn run<T, F>(
        &self,
        shared: &Shared,
        message: &MessageId,
        stage: BodyStage,
        prefetch: bool,
        f: F,
    ) -> Result<Job<T>, EngineError>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let (worker, lane) = self.permit(prefetch).await?;
        let hook = shared.options.body_hook.clone();
        let id = message.clone();
        let mut handle = tokio::task::spawn_blocking(move || {
            if let Some(h) = hook {
                h.before(stage, &id);
            }
            f()
        });
        let budget = shared.options.body_budget;
        if let Ok(joined) = tokio::time::timeout(budget, &mut handle).await {
            drop((worker, lane));
            return joined
                .map(Job::Done)
                .map_err(|_| crate::error::internal("Preparing the message failed."));
        }
        // Over budget: the thread cannot be stopped. Give the worker back
        // while an overrun slot is free (so other messages stay readable),
        // record the message once, and let the job finish.
        tracing::warn!(event = "body_work_over_budget", stage = ?stage);
        let held = if let Ok(slot) = Arc::clone(&self.overrun).try_acquire_owned() {
            drop(worker);
            (None, Some(slot))
        } else {
            (Some(worker), None)
        };
        drop(lane);
        record_block(shared, message, stage).await;
        let _ = handle.await;
        drop(held);
        Ok(Job::Overrun)
    }

    /// One computation per (message, mode), shared by every caller; the
    /// caller waits at most the budget. `compute` runs in a task of its own.
    pub(crate) async fn single_flight<F, Fut>(
        self: &Arc<Self>,
        budget: Duration,
        key: (MessageId, bool),
        compute: F,
    ) -> Result<MessageBody, EngineError>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<MessageBody, EngineError>> + Send + 'static,
    {
        let mut rx = {
            let mut flights = self.lock();
            match flights.get(&key) {
                Some(Flight::Failed(at, e)) if at.elapsed() < FAILURE_TTL => {
                    return Err(e.clone());
                }
                Some(Flight::Running(rx)) => rx.clone(),
                _ => {
                    let (tx, rx) = watch::channel(None);
                    flights.insert(key.clone(), Flight::Running(rx.clone()));
                    let me = Arc::clone(self);
                    let fut = compute();
                    let k = key.clone();
                    tokio::spawn(async move {
                        let result = fut.await;
                        {
                            let mut flights = me.lock();
                            match &result {
                                Ok(_) => {
                                    flights.remove(&k);
                                }
                                Err(e) => {
                                    flights.insert(
                                        k,
                                        Flight::Failed(std::time::Instant::now(), e.clone()),
                                    );
                                }
                            }
                            flights.retain(|_, f| match f {
                                Flight::Failed(at, _) => at.elapsed() < FAILURE_TTL,
                                Flight::Running(_) => true,
                            });
                        }
                        let _ = tx.send(Some(Arc::new(result)));
                    });
                    rx
                }
            }
        };
        let wait = async {
            loop {
                if let Some(r) = rx.borrow_and_update().clone() {
                    return Some(r);
                }
                if rx.changed().await.is_err() {
                    return rx.borrow().clone();
                }
            }
        };
        match tokio::time::timeout(budget, wait).await {
            Ok(Some(r)) => (*r).clone(),
            Ok(None) => Err(crate::error::internal("Preparing the message failed.")),
            Err(_) => Err(not_ready()),
        }
    }
}

async fn record_block(shared: &Shared, message: &MessageId, stage: BodyStage) {
    let id = message.clone();
    let version = crate::html_cache::SANITIZER_VERSION;
    let stage: RenderStage = stage.into();
    if let Err(e) = shared
        .store
        .transaction(move |tx| tx.messages().set_render_block(&id, version, stage))
        .await
    {
        tracing::warn!(event = "body_render_block_failed", code = e.code());
    }
}
