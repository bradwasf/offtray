//! Retry decisions for provider operations from the [`ErrorCategory`] an
//! adapter reported. Pure and deterministic: randomness is injected.

use std::time::Duration;

use offtray_contracts::ErrorCategory;

/// Backoff parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RetryPolicy {
    /// Base delay. Default 1 s.
    pub base: Duration,
    /// Upper bound of the exponential delay. Default 5 min.
    pub cap: Duration,
    /// Upper bound applied to a provider's Retry-After, so a hostile or buggy
    /// server cannot park the account forever. Default 1 h.
    pub max_retry_after: Duration,
    /// Failed attempts after which retrying stops. Default 12.
    pub max_attempts: u32,
}

impl Default for RetryPolicy {
    fn default() -> Self {
        Self {
            base: Duration::from_secs(1),
            cap: Duration::from_mins(5),
            max_retry_after: Duration::from_hours(1),
            max_attempts: 12,
        }
    }
}

/// Why no automatic retry happens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StopReason {
    /// `auth`: ask the owner to reauthorize.
    NeedsReauth,
    Permanent,
    /// The provider lacks the capability; never substitute a destructive fallback.
    Unsupported,
    /// The provider may have applied the operation (e.g. an SMTP timeout
    /// after DATA): retrying could duplicate a send.
    Ambiguous,
    /// Never downgrade or retry in plaintext.
    Tls,
    AttemptsExhausted,
}

/// What to do after a failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RetryDecision {
    /// Repeat the same operation after `delay`.
    Retry { delay: Duration },
    /// Provider state moved: reconcile (a full resync for `invalid_cursor`)
    /// after `delay`; do not blindly repeat.
    Reconcile { delay: Duration },
    /// Do not retry automatically.
    Stop { reason: StopReason },
}

/// A uniform sample in `[0, 1)`; anything else (NaN, infinities, out of
/// range) is clamped, NaN counts as 0.5.
fn safe_random(rng: &mut dyn FnMut() -> f64) -> f64 {
    let r = rng();
    if r.is_finite() {
        r.clamp(0.0, 1.0 - f64::EPSILON)
    } else {
        0.5
    }
}

/// [`next_retry_delay_with`] and the default policy.
pub fn next_retry_delay(
    attempt: u32,
    category: ErrorCategory,
    retry_after: Option<Duration>,
    rng: &mut dyn FnMut() -> f64,
) -> RetryDecision {
    next_retry_delay_with(attempt, category, retry_after, rng, &RetryPolicy::default())
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn millis_f64_to_duration(ms: f64) -> Duration {
    if ms.is_finite() && ms > 0.0 {
        Duration::from_millis(ms.round().min(u64::MAX as f64) as u64)
    } else {
        Duration::ZERO
    }
}

/// Jittered exponential backoff ("equal jitter"): the exponential delay
/// `min(cap, base * 2^attempt)` is split in half; one half is fixed, the
/// other random, so retries spread out but never collapse to zero. A
/// Retry-After is honoured as a lower bound, clamped to `max_retry_after`.
/// `attempt` is the number of failed attempts so far (0 for the first retry).
///
/// Never retried: `auth`, `permanent`, `unsupported`, `ambiguous`, `tls`.
/// `invalid_cursor`, `conflict` and `not_found` reconcile instead of
/// repeating the operation (immediately on the first failure without a
/// Retry-After).
pub fn next_retry_delay_with(
    attempt: u32,
    category: ErrorCategory,
    retry_after: Option<Duration>,
    rng: &mut dyn FnMut() -> f64,
    policy: &RetryPolicy,
) -> RetryDecision {
    let stop = match category {
        ErrorCategory::Auth => Some(StopReason::NeedsReauth),
        ErrorCategory::Permanent => Some(StopReason::Permanent),
        ErrorCategory::Unsupported => Some(StopReason::Unsupported),
        ErrorCategory::Ambiguous => Some(StopReason::Ambiguous),
        ErrorCategory::Tls => Some(StopReason::Tls),
        _ => None,
    };
    if let Some(reason) = stop {
        return RetryDecision::Stop { reason };
    }
    if attempt >= policy.max_attempts {
        return RetryDecision::Stop {
            reason: StopReason::AttemptsExhausted,
        };
    }

    let exp = policy
        .base
        .checked_mul(1u32.checked_shl(attempt.min(31)).unwrap_or(u32::MAX))
        .unwrap_or(policy.cap)
        .min(policy.cap);
    let exp_ms = exp.as_secs_f64() * 1000.0;
    let jittered = millis_f64_to_duration(exp_ms / 2.0 + safe_random(rng) * (exp_ms / 2.0));
    let retry_after = retry_after
        .filter(|d| !d.is_zero())
        .map_or(Duration::ZERO, |d| d.min(policy.max_retry_after));
    let delay = jittered.max(retry_after);

    match category {
        ErrorCategory::InvalidCursor | ErrorCategory::Conflict | ErrorCategory::NotFound => {
            RetryDecision::Reconcile {
                delay: if attempt == 0 && retry_after.is_zero() {
                    Duration::ZERO
                } else {
                    delay
                },
            }
        }
        _ => RetryDecision::Retry { delay },
    }
}
