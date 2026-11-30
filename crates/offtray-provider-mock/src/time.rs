//! Time for the mock: either a [`VirtualClock`] that moves only when a test
//! advances it (latency, live-demo arrivals and timestamps are then fully
//! deterministic), or the host's [`Clock`] with Tokio timers.
//!
//! Waiting never polls: a virtual sleep parks on a oneshot channel that
//! [`VirtualClock::advance`] completes; a host sleep is a Tokio timer.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use offtray_contracts::Instant;
use offtray_contracts::provider::Clock;
use tokio::sync::oneshot;

/// A clock that only moves when told to. Implements the contract's [`Clock`].
#[derive(Debug)]
pub struct VirtualClock {
    inner: Mutex<VirtualInner>,
}

#[derive(Debug)]
struct VirtualInner {
    now_ms: i64,
    next_id: u64,
    timers: BTreeMap<(i64, u64), oneshot::Sender<()>>,
}

impl VirtualClock {
    pub fn new(start: Instant) -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::new(VirtualInner {
                now_ms: start.as_millis(),
                next_id: 0,
                timers: BTreeMap::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, VirtualInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn now_ms(&self) -> i64 {
        self.lock().now_ms
    }

    /// Moves time forward and wakes every sleeper whose deadline has passed,
    /// in deadline order. Returns how many were woken.
    pub fn advance(&self, by: Duration) -> usize {
        let ms = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
        let mut inner = self.lock();
        let target = inner
            .now_ms
            .saturating_add(ms)
            .min(Instant::MAX.as_millis());
        inner.now_ms = target;
        let due: Vec<(i64, u64)> = inner
            .timers
            .range(..=(target, u64::MAX))
            .map(|(k, _)| *k)
            .collect();
        let mut woken = 0;
        for key in due {
            if let Some(tx) = inner.timers.remove(&key)
                && tx.send(()).is_ok()
            {
                woken += 1;
            }
        }
        woken
    }

    /// Sleepers currently parked on this clock (cancelled ones excluded).
    pub fn pending_timers(&self) -> usize {
        let mut inner = self.lock();
        inner.timers.retain(|_, tx| !tx.is_closed());
        inner.timers.len()
    }

    /// Resolves once the clock reaches `deadline_ms`.
    pub(crate) fn sleep_until(&self, deadline_ms: i64) -> oneshot::Receiver<()> {
        let (tx, rx) = oneshot::channel();
        let mut inner = self.lock();
        if deadline_ms <= inner.now_ms {
            let _ = tx.send(());
        } else {
            inner.timers.retain(|_, tx| !tx.is_closed());
            let id = inner.next_id;
            inner.next_id += 1;
            inner.timers.insert((deadline_ms, id), tx);
        }
        rx
    }
}

impl Clock for VirtualClock {
    fn now(&self) -> Instant {
        Instant::from_millis(self.now_ms()).unwrap_or(Instant::UNIX_EPOCH)
    }
}

/// The time source of a mock server.
#[derive(Clone)]
pub enum MockTime {
    /// Deterministic: moves only through [`VirtualClock::advance`].
    Virtual(Arc<VirtualClock>),
    /// The host's clock for "now", Tokio timers for waiting.
    Host(Arc<dyn Clock>),
}

impl fmt::Debug for MockTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Virtual(c) => f.debug_tuple("Virtual").field(&c.now_ms()).finish(),
            Self::Host(_) => f.write_str("Host"),
        }
    }
}

pub(crate) type Sleep = Pin<Box<dyn Future<Output = ()> + Send>>;

impl MockTime {
    /// A fresh virtual clock starting at `start`.
    pub fn virtual_at(start: Instant) -> Self {
        Self::Virtual(VirtualClock::new(start))
    }

    pub fn now(&self) -> Instant {
        match self {
            Self::Virtual(c) => c.now(),
            Self::Host(c) => c.now(),
        }
    }

    pub fn now_ms(&self) -> i64 {
        self.now().as_millis()
    }

    /// The virtual clock, when this is one.
    pub fn as_virtual(&self) -> Option<&Arc<VirtualClock>> {
        match self {
            Self::Virtual(c) => Some(c),
            Self::Host(_) => None,
        }
    }

    pub(crate) fn sleep(&self, d: Duration) -> Sleep {
        let deadline = self
            .now_ms()
            .saturating_add(i64::try_from(d.as_millis()).unwrap_or(i64::MAX));
        self.sleep_until(deadline)
    }

    pub(crate) fn sleep_until(&self, deadline_ms: i64) -> Sleep {
        match self {
            Self::Virtual(c) => {
                let rx = c.sleep_until(deadline_ms);
                Box::pin(async move {
                    // A dropped sender (clock gone) must not end the sleep early.
                    if rx.await.is_err() {
                        std::future::pending::<()>().await;
                    }
                })
            }
            Self::Host(_) => {
                let wait = u64::try_from(deadline_ms.saturating_sub(self.now_ms())).unwrap_or(0);
                Box::pin(tokio::time::sleep(Duration::from_millis(wait)))
            }
        }
    }
}
