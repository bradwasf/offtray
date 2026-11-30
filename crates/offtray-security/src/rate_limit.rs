//! Token-bucket rate limiting with bounded memory and an injected clock.
//!
//! [`TokenBucketLimiter`] keys buckets by string (client address, route).
//! Memory is bounded by `max_keys`: beyond it the least recently used key is
//! evicted. An evicted key starts again with a full bucket, so eviction can
//! only loosen the limit for keys idle long enough to be least recently
//! used; the **global** limiters of [`AuthRateLimiter`] (one bucket per
//! route, never evicted) bound distributed guessing regardless.
//!
//! Arithmetic is exact and integer only: a token is `refill_every` worth of
//! millisecond ticks and a bucket gains one tick per elapsed millisecond.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::clock::Clock;

/// Shape of one bucket.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateLimit {
    /// Maximum burst (bucket size, tokens).
    pub capacity: u32,
    /// Time to regain one token.
    pub refill_every: Duration,
}

impl RateLimit {
    pub const fn new(capacity: u32, refill_every: Duration) -> Self {
        Self {
            capacity,
            refill_every,
        }
    }
}

/// Result of [`TokenBucketLimiter::take`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RateDecision {
    pub allowed: bool,
    /// Whole tokens left after this call.
    pub remaining: u32,
    /// When refused: how long until the request would be allowed (for
    /// `Retry-After`). Zero when allowed.
    pub retry_after: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("rate limit needs capacity >= 1, a non-zero refill interval and max_keys >= 1")]
pub struct InvalidRateLimit;

#[derive(Debug)]
struct Bucket {
    ticks: u128,
    updated_at: i64,
    seq: u64,
}

#[derive(Debug, Default)]
struct State {
    buckets: HashMap<String, Bucket>,
    /// Recency order: sequence number -> key.
    order: BTreeMap<u64, String>,
    next_seq: u64,
}

/// In-memory token bucket keyed by string.
pub struct TokenBucketLimiter {
    limit: RateLimit,
    capacity_ticks: u128,
    refill_ms: u128,
    max_keys: usize,
    clock: Arc<dyn Clock>,
    state: Mutex<State>,
}

impl fmt::Debug for TokenBucketLimiter {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenBucketLimiter")
            .field("limit", &self.limit)
            .field("max_keys", &self.max_keys)
            .field("size", &self.size())
            .finish_non_exhaustive()
    }
}

/// Default bound on tracked keys per limiter.
pub const DEFAULT_MAX_KEYS: usize = 10_000;
/// Keys longer than this are truncated before use (memory bound).
const MAX_KEY_LEN: usize = 128;

impl TokenBucketLimiter {
    pub fn new(
        limit: RateLimit,
        max_keys: usize,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, InvalidRateLimit> {
        let refill_ms = limit.refill_every.as_millis();
        if limit.capacity == 0 || refill_ms == 0 || max_keys == 0 {
            return Err(InvalidRateLimit);
        }
        Ok(Self {
            limit,
            capacity_ticks: u128::from(limit.capacity) * refill_ms,
            refill_ms,
            max_keys,
            clock,
            state: Mutex::new(State::default()),
        })
    }

    pub const fn limit(&self) -> RateLimit {
        self.limit
    }

    /// Number of tracked keys.
    pub fn size(&self) -> usize {
        self.state.lock().map_or(0, |s| s.buckets.len())
    }

    /// Takes one token for `key`.
    pub fn take(&self, key: &str) -> RateDecision {
        self.take_n(key, 1)
    }

    /// Takes `cost` tokens (1..=capacity) for `key`.
    pub fn take_n(&self, key: &str, cost: u32) -> RateDecision {
        let cost = cost.clamp(1, self.limit.capacity);
        let key = truncate(key);
        let now = self.clock.now().as_millis();
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let state = &mut *guard;
        state.next_seq += 1;
        let seq = state.next_seq;

        let tokens = if let Some(bucket) = state.buckets.get_mut(key) {
            state.order.remove(&bucket.seq);
            let elapsed = u128::try_from(now.saturating_sub(bucket.updated_at)).unwrap_or(0);
            bucket.ticks = bucket
                .ticks
                .saturating_add(elapsed)
                .min(self.capacity_ticks);
            bucket.updated_at = now;
            bucket.seq = seq;
            &mut bucket.ticks
        } else {
            while state.buckets.len() >= self.max_keys {
                let Some((_, oldest)) = state.order.pop_first() else {
                    break;
                };
                state.buckets.remove(&oldest);
            }
            let bucket = state.buckets.entry(key.to_owned()).or_insert(Bucket {
                ticks: self.capacity_ticks,
                updated_at: now,
                seq,
            });
            &mut bucket.ticks
        };
        let need = u128::from(cost) * self.refill_ms;
        let decision = if *tokens >= need {
            *tokens -= need;
            RateDecision {
                allowed: true,
                remaining: self.whole(*tokens),
                retry_after: Duration::ZERO,
            }
        } else {
            // One tick per millisecond: the deficit is the wait.
            let deficit_ms = need - *tokens;
            RateDecision {
                allowed: false,
                remaining: self.whole(*tokens),
                retry_after: Duration::from_millis(u64::try_from(deficit_ms).unwrap_or(u64::MAX)),
            }
        };
        state.order.insert(seq, key.to_owned());
        decision
    }

    fn whole(&self, ticks: u128) -> u32 {
        u32::try_from(ticks / self.refill_ms).unwrap_or(u32::MAX)
    }

    /// Forgets `key` (e.g. after a successful sign-in).
    pub fn reset(&self, key: &str) {
        let key = truncate(key);
        if let Ok(mut s) = self.state.lock()
            && let Some(b) = s.buckets.remove(key)
        {
            s.order.remove(&b.seq);
        }
    }
}

fn truncate(key: &str) -> &str {
    if key.len() <= MAX_KEY_LEN {
        return key;
    }
    let mut end = MAX_KEY_LEN;
    while !key.is_char_boundary(end) {
        end -= 1;
    }
    &key[..end]
}

/* ---------------------------------------------------------------- presets */

/// Public (unauthenticated) routes with their own limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum PublicAuthRoute {
    /// `POST /auth/enroll` (setup and pairing codes).
    Enroll,
    /// `POST /auth/passkeys/login/options`.
    PasskeyLoginOptions,
    /// `POST /auth/passkeys/login/verify`.
    PasskeyLoginVerify,
    /// `POST /auth/recovery`.
    Recovery,
    /// `POST /auth/desktop/exchange`.
    BootstrapExchange,
}

impl PublicAuthRoute {
    pub const ALL: [Self; 5] = [
        Self::Enroll,
        Self::PasskeyLoginOptions,
        Self::PasskeyLoginVerify,
        Self::Recovery,
        Self::BootstrapExchange,
    ];

    /// `(per client, global)` defaults.
    pub const fn default_limits(self) -> (RateLimit, RateLimit) {
        const fn secs(n: u64) -> Duration {
            Duration::from_secs(n)
        }
        match self {
            // 5 tries, then one a minute per client; 20 then one per 15 s overall.
            Self::Enroll => (RateLimit::new(5, secs(60)), RateLimit::new(20, secs(15))),
            Self::PasskeyLoginOptions => (
                RateLimit::new(20, secs(3)),
                RateLimit::new(120, Duration::from_millis(500)),
            ),
            Self::PasskeyLoginVerify => (RateLimit::new(10, secs(6)), RateLimit::new(60, secs(1))),
            Self::Recovery => (RateLimit::new(5, secs(60)), RateLimit::new(10, secs(60))),
            Self::BootstrapExchange => (RateLimit::new(5, secs(10)), RateLimit::new(10, secs(10))),
        }
    }
}

/// Per-client and global limiters for every [`PublicAuthRoute`].
#[derive(Debug)]
pub struct AuthRateLimiter {
    per_client: BTreeMap<PublicAuthRoute, TokenBucketLimiter>,
    global: BTreeMap<PublicAuthRoute, TokenBucketLimiter>,
}

impl AuthRateLimiter {
    /// The default limits, `DEFAULT_MAX_KEYS` clients per route.
    pub fn with_defaults(clock: &Arc<dyn Clock>) -> Result<Self, InvalidRateLimit> {
        Self::new(PublicAuthRoute::default_limits, DEFAULT_MAX_KEYS, clock)
    }

    /// Custom limits: `limits(route)` returns `(per client, global)`.
    pub fn new(
        limits: impl Fn(PublicAuthRoute) -> (RateLimit, RateLimit),
        max_clients: usize,
        clock: &Arc<dyn Clock>,
    ) -> Result<Self, InvalidRateLimit> {
        let mut per_client = BTreeMap::new();
        let mut global = BTreeMap::new();
        for route in PublicAuthRoute::ALL {
            let (client, all) = limits(route);
            per_client.insert(
                route,
                TokenBucketLimiter::new(client, max_clients, Arc::clone(clock))?,
            );
            global.insert(route, TokenBucketLimiter::new(all, 1, Arc::clone(clock))?);
        }
        Ok(Self { per_client, global })
    }

    /// Charges one request of `client_key` (normally the client address from
    /// [`crate::guards::decide_forwarded`]) to `route`. The global bucket is
    /// only charged when the client's own bucket allows the request.
    pub fn check(&self, route: PublicAuthRoute, client_key: &str) -> RateDecision {
        let (Some(client), Some(global)) = (self.per_client.get(&route), self.global.get(&route))
        else {
            return RateDecision {
                allowed: false,
                remaining: 0,
                retry_after: Duration::from_secs(60),
            };
        };
        let mine = client.take(client_key);
        if !mine.allowed {
            return mine;
        }
        let all = global.take("*");
        if all.allowed {
            RateDecision {
                allowed: true,
                remaining: mine.remaining.min(all.remaining),
                retry_after: Duration::ZERO,
            }
        } else {
            all
        }
    }

    /// The limiter of one route (tests, diagnostics).
    pub fn per_client(&self, route: PublicAuthRoute) -> Option<&TokenBucketLimiter> {
        self.per_client.get(&route)
    }
}

/// Seconds for a `Retry-After` header (at least 1).
pub fn retry_after_secs(decision: &RateDecision) -> u64 {
    let d = decision.retry_after;
    (d.as_secs() + u64::from(d.subsec_nanos() > 0)).max(1)
}
