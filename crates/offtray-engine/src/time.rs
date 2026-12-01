//! Time: the injected [`Clock`] says what time it is, a [`Timer`] waits
//! until a given instant. Every wait in the engine goes through a `Timer`,
//! so tests drive the whole engine with [`ManualClock`] (virtual time) and
//! can count how often it wakes up.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use offtray_contracts::Instant;
use offtray_contracts::provider::Clock;
use tokio::sync::oneshot;

/// A boxed sleep future.
pub type Sleep = Pin<Box<dyn Future<Output = ()> + Send>>;

/// Waits for instants of the engine's clock.
pub trait Timer: Send + Sync + fmt::Debug {
    /// Completes once the clock has reached `deadline` (at once when it
    /// already has). Dropping the future cancels the wait.
    fn sleep_until(&self, deadline: Instant) -> Sleep;
}

/// `deadline` plus `d`, saturating at the representable range.
pub(crate) fn after(now: Instant, d: Duration) -> Instant {
    now.checked_add(d).unwrap_or(Instant::MAX)
}

/// Tokio timers measured against an injected wall [`Clock`]. Long waits are
/// split into chunks of at most [`TokioTimer::MAX_CHUNK`] and re-checked
/// against the clock, so a host that slept (the monotonic clock stops on
/// some platforms) or a wall-clock jump delays a wake-up by at most one
/// chunk. Only armed timers wake; with nothing scheduled nothing runs.
#[derive(Clone)]
pub struct TokioTimer {
    clock: Arc<dyn Clock>,
}

impl TokioTimer {
    pub const MAX_CHUNK: Duration = Duration::from_mins(15);

    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self { clock }
    }
}

impl fmt::Debug for TokioTimer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("TokioTimer")
    }
}

impl Timer for TokioTimer {
    fn sleep_until(&self, deadline: Instant) -> Sleep {
        let clock = Arc::clone(&self.clock);
        Box::pin(async move {
            loop {
                let Some(left) = deadline.duration_since(clock.now()) else {
                    return;
                };
                if left.is_zero() {
                    return;
                }
                tokio::time::sleep(left.min(Self::MAX_CHUNK)).await;
            }
        })
    }
}

/// A clock and timer that only move when told to: deterministic tests and
/// measurements of idle behaviour ([`ManualClock::wakeups`]).
pub struct ManualClock {
    inner: Mutex<ManualInner>,
    wakeups: AtomicU64,
    armed: AtomicU64,
}

struct ManualInner {
    now_ms: i64,
    next_id: u64,
    timers: BTreeMap<(i64, u64), oneshot::Sender<()>>,
}

impl fmt::Debug for ManualClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManualClock")
            .field("now_ms", &self.lock().now_ms)
            .field("wakeups", &self.wakeups())
            .finish_non_exhaustive()
    }
}

impl ManualClock {
    pub fn new(start: Instant) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(ManualInner {
                now_ms: start.as_millis(),
                next_id: 0,
                timers: BTreeMap::new(),
            }),
            wakeups: AtomicU64::new(0),
            armed: AtomicU64::new(0),
        })
    }

    fn lock(&self) -> MutexGuard<'_, ManualInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Moves time forward by `by` and fires every timer that came due, in
    /// deadline order. Returns how many fired.
    pub fn advance(&self, by: Duration) -> usize {
        let ms = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
        let target = self.lock().now_ms.saturating_add(ms);
        self.set_millis(target)
    }

    /// Jumps to `at` (never backwards) and fires due timers.
    pub fn set(&self, at: Instant) -> usize {
        self.set_millis(at.as_millis())
    }

    fn set_millis(&self, target: i64) -> usize {
        let mut inner = self.lock();
        let target = target.max(inner.now_ms).min(Instant::MAX.as_millis());
        inner.now_ms = target;
        let due: Vec<(i64, u64)> = inner
            .timers
            .range(..=(target, u64::MAX))
            .map(|(k, _)| *k)
            .collect();
        let mut fired = 0;
        for key in due {
            if let Some(tx) = inner.timers.remove(&key)
                && tx.send(()).is_ok()
            {
                fired += 1;
            }
        }
        drop(inner);
        self.wakeups.fetch_add(fired as u64, Ordering::Relaxed);
        fired
    }

    /// Timers currently armed (dropped waits excluded).
    pub fn pending_timers(&self) -> usize {
        let mut inner = self.lock();
        inner.timers.retain(|_, tx| !tx.is_closed());
        inner.timers.len()
    }

    /// The earliest armed deadline.
    pub fn next_deadline(&self) -> Option<Instant> {
        let mut inner = self.lock();
        inner.timers.retain(|_, tx| !tx.is_closed());
        inner
            .timers
            .keys()
            .next()
            .and_then(|(ms, _)| Instant::from_millis(*ms).ok())
    }

    /// Timers that fired (woke a waiter) since creation.
    pub fn wakeups(&self) -> u64 {
        self.wakeups.load(Ordering::Relaxed)
    }

    /// Timers armed since creation (including ones dropped unfired).
    pub fn armed(&self) -> u64 {
        self.armed.load(Ordering::Relaxed)
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        Instant::from_millis(self.lock().now_ms).unwrap_or(Instant::UNIX_EPOCH)
    }
}

impl Timer for ManualClock {
    fn sleep_until(&self, deadline: Instant) -> Sleep {
        let (tx, rx) = oneshot::channel();
        {
            let mut inner = self.lock();
            if deadline.as_millis() <= inner.now_ms {
                let _ = tx.send(());
            } else {
                inner.timers.retain(|_, t| !t.is_closed());
                let id = inner.next_id;
                inner.next_id += 1;
                inner.timers.insert((deadline.as_millis(), id), tx);
                self.armed.fetch_add(1, Ordering::Relaxed);
            }
        }
        Box::pin(async move {
            if rx.await.is_err() {
                // The clock is gone: never complete early.
                std::future::pending::<()>().await;
            }
        })
    }
}
