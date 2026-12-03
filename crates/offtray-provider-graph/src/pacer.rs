//! Per-account request pacing: a token bucket of Graph requests, a hold
//! after `Retry-After`, and a semaphore bounding requests in flight. Waiting
//! uses Tokio timers only while a request is actually waiting; an idle
//! account has no timer.

use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use offtray_contracts::provider::{CancellationToken, ProviderError};
use tokio::sync::{Semaphore, SemaphorePermit};
use tokio::time::Instant;

use crate::config::QuotaOptions;

struct Bucket {
    tokens: f64,
    last: Instant,
    blocked_until: Option<Instant>,
}

pub(crate) struct Pacer {
    bucket: Mutex<Bucket>,
    per_sec: f64,
    burst: f64,
    in_flight: Semaphore,
    max_wait: Duration,
}

impl std::fmt::Debug for Pacer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pacer")
            .field("per_sec", &self.per_sec)
            .field("burst", &self.burst)
            .finish_non_exhaustive()
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

async fn sleep(d: Duration, cancel: &CancellationToken) -> Result<(), ProviderError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(ProviderError::cancelled()),
        () = tokio::time::sleep(d) => Ok(()),
    }
}

impl Pacer {
    pub(crate) fn new(quota: QuotaOptions, max_concurrency: usize, max_wait: Duration) -> Self {
        let burst = f64::from(quota.burst.max(1));
        Self {
            bucket: Mutex::new(Bucket {
                tokens: burst,
                last: Instant::now(),
                blocked_until: None,
            }),
            per_sec: f64::from(quota.requests_per_minute.max(1)) / 60.0,
            burst,
            in_flight: Semaphore::new(max_concurrency.max(1)),
            max_wait,
        }
    }

    /// Waits for `cost` requests' worth of budget and a free slot. Fails `rate_limited` at once
    /// when a provider hold lasts longer than `max_wait`.
    pub(crate) async fn acquire(
        &self,
        cost: u32,
        cancel: &CancellationToken,
    ) -> Result<SemaphorePermit<'_>, ProviderError> {
        let cost = f64::from(cost).min(self.burst);
        loop {
            let wait = {
                let mut b = lock(&self.bucket);
                let now = Instant::now();
                let elapsed = now.saturating_duration_since(b.last).as_secs_f64();
                b.tokens = elapsed.mul_add(self.per_sec, b.tokens).min(self.burst);
                b.last = now;
                match b.blocked_until {
                    Some(until) if until > now => Some(until - now),
                    _ => {
                        b.blocked_until = None;
                        if b.tokens >= cost {
                            b.tokens -= cost;
                            None
                        } else {
                            Some(Duration::from_secs_f64((cost - b.tokens) / self.per_sec))
                        }
                    }
                }
            };
            match wait {
                None => break,
                Some(w) if w > self.max_wait => {
                    return Err(ProviderError::rate_limited(
                        "Microsoft is limiting requests for this mailbox.",
                        Some(w),
                    )
                    .with_diagnostic("pacer:hold"));
                }
                Some(w) => sleep(w, cancel).await?,
            }
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(ProviderError::cancelled()),
            p = self.in_flight.acquire() => p.map_err(|_| ProviderError::transient("The Microsoft Graph client is shutting down.")),
        }
    }

    /// Holds every request until `d` has passed (provider `Retry-After`).
    pub(crate) fn hold(&self, d: Duration) {
        let until = Instant::now() + d;
        let mut b = lock(&self.bucket);
        if b.blocked_until.is_none_or(|u| u < until) {
            b.blocked_until = Some(until);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn paces_units_and_honours_holds() {
        let p = Pacer::new(
            QuotaOptions {
                requests_per_minute: 600,
                burst: 20,
            },
            2,
            Duration::from_secs(30),
        );
        let cancel = CancellationToken::new();
        let start = Instant::now();
        drop(p.acquire(20, &cancel).await);
        drop(p.acquire(20, &cancel).await);
        // 10 units per second: the second 20-unit request waited ~2 s.
        assert!(start.elapsed() >= Duration::from_secs(2));
        p.hold(Duration::from_secs(5));
        let t = Instant::now();
        drop(p.acquire(1, &cancel).await);
        assert!(t.elapsed() >= Duration::from_secs(5));
        p.hold(Duration::from_secs(120));
        let e = p.acquire(1, &cancel).await.err();
        assert_eq!(
            e.map(|e| e.category),
            Some(offtray_contracts::ErrorCategory::RateLimited)
        );
    }
}
