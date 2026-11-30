//! Time. Every component takes an injected [`Clock`] (the contract's trait,
//! epoch milliseconds) so tests are deterministic.

use std::sync::atomic::{AtomicI64, Ordering};
use std::time::Duration;

use offtray_contracts::Instant;
pub use offtray_contracts::provider::{Clock, SystemClock};

/// A clock that only moves when told to. For tests and demo mode.
#[derive(Debug)]
pub struct ManualClock {
    millis: AtomicI64,
}

impl ManualClock {
    pub fn new(start: Instant) -> Self {
        Self {
            millis: AtomicI64::new(start.as_millis()),
        }
    }

    /// 2026-01-01T00:00:00Z, a fixed start for tests.
    pub fn at_test_epoch() -> Self {
        Self {
            millis: AtomicI64::new(1_767_225_600_000),
        }
    }

    pub fn advance(&self, by: Duration) {
        let ms = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
        let _ = self
            .millis
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |m| {
                Some(m.saturating_add(ms).min(Instant::MAX.as_millis()))
            });
    }

    pub fn set(&self, at: Instant) {
        self.millis.store(at.as_millis(), Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        Instant::from_millis(self.millis.load(Ordering::SeqCst)).unwrap_or(Instant::MAX)
    }
}

/// `at + by`, saturating at [`Instant::MAX`].
pub fn add(at: Instant, by: Duration) -> Instant {
    at.checked_add(by).unwrap_or(Instant::MAX)
}

/// Milliseconds from `earlier` to `later`; 0 if `later` is not after `earlier`.
pub fn elapsed(earlier: Instant, later: Instant) -> Duration {
    later.duration_since(earlier).unwrap_or(Duration::ZERO)
}
