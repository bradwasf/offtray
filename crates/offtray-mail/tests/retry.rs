//! Retry policy.

#![allow(
    clippy::assert_is_empty,
    clippy::needless_raw_string_hashes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic
)]

mod common;

use std::time::Duration;

use common::Rng;
use offtray_contracts::ErrorCategory;
use offtray_mail::retry::{
    RetryDecision, RetryPolicy, StopReason, next_retry_delay, next_retry_delay_with,
};

fn fixed(v: f64) -> impl FnMut() -> f64 {
    move || v
}

fn ms(v: u64) -> Duration {
    Duration::from_millis(v)
}

#[test]
fn never_retries_auth_permanent_unsupported_ambiguous_or_tls() {
    for (category, reason) in [
        (ErrorCategory::Auth, StopReason::NeedsReauth),
        (ErrorCategory::Permanent, StopReason::Permanent),
        (ErrorCategory::Unsupported, StopReason::Unsupported),
        (ErrorCategory::Ambiguous, StopReason::Ambiguous),
        (ErrorCategory::Tls, StopReason::Tls),
    ] {
        assert_eq!(
            next_retry_delay(0, category, Some(ms(1_000)), &mut fixed(0.5)),
            RetryDecision::Stop { reason }
        );
    }
}

#[test]
fn grows_exponentially_with_equal_jitter_and_is_capped() {
    let policy = RetryPolicy {
        base: ms(1_000),
        cap: ms(60_000),
        max_attempts: 50,
        ..RetryPolicy::default()
    };
    let at = |attempt: u32, r: f64| {
        next_retry_delay_with(
            attempt,
            ErrorCategory::Transient,
            None,
            &mut fixed(r),
            &policy,
        )
    };
    assert_eq!(at(0, 0.0), RetryDecision::Retry { delay: ms(500) });
    assert_eq!(at(0, 0.999_999), RetryDecision::Retry { delay: ms(1_000) });
    assert_eq!(at(3, 0.0), RetryDecision::Retry { delay: ms(4_000) });
    assert_eq!(at(3, 0.5), RetryDecision::Retry { delay: ms(6_000) });
    assert_eq!(at(20, 0.5), RetryDecision::Retry { delay: ms(45_000) });
    assert_eq!(at(40, 1.0), RetryDecision::Retry { delay: ms(60_000) });
    let unbounded = RetryPolicy {
        max_attempts: u32::MAX,
        ..policy
    };
    assert_eq!(
        next_retry_delay_with(
            u32::MAX - 1,
            ErrorCategory::Transient,
            None,
            &mut fixed(1.0),
            &unbounded
        ),
        RetryDecision::Retry { delay: ms(60_000) }
    );
}

#[test]
fn honours_retry_after_as_a_lower_bound_clamped() {
    assert_eq!(
        next_retry_delay(
            0,
            ErrorCategory::RateLimited,
            Some(ms(30_000)),
            &mut fixed(0.5)
        ),
        RetryDecision::Retry { delay: ms(30_000) }
    );
    assert_eq!(
        next_retry_delay(
            0,
            ErrorCategory::Transient,
            Some(Duration::from_hours(10 * 24)),
            &mut fixed(0.5)
        ),
        RetryDecision::Retry {
            delay: ms(3_600_000)
        }
    );
    for bad in [None, Some(Duration::ZERO)] {
        assert_eq!(
            next_retry_delay(0, ErrorCategory::RateLimited, bad, &mut fixed(0.0)),
            RetryDecision::Retry { delay: ms(500) }
        );
    }
}

#[test]
fn reconciles_instead_of_repeating_for_cursor_conflict_and_not_found() {
    for category in [
        ErrorCategory::InvalidCursor,
        ErrorCategory::Conflict,
        ErrorCategory::NotFound,
    ] {
        assert_eq!(
            next_retry_delay(0, category, None, &mut fixed(0.5)),
            RetryDecision::Reconcile {
                delay: Duration::ZERO
            }
        );
        assert_eq!(
            next_retry_delay(2, category, None, &mut fixed(0.0)),
            RetryDecision::Reconcile { delay: ms(2_000) }
        );
        assert_eq!(
            next_retry_delay(0, category, Some(ms(7_000)), &mut fixed(0.0)),
            RetryDecision::Reconcile { delay: ms(7_000) }
        );
    }
}

#[test]
fn stops_after_max_attempts() {
    assert_eq!(
        next_retry_delay(12, ErrorCategory::Transient, None, &mut fixed(0.5)),
        RetryDecision::Stop {
            reason: StopReason::AttemptsExhausted
        }
    );
}

#[test]
fn is_deterministic_for_a_seeded_rng_and_tolerates_broken_samples() {
    let run = || {
        let mut rng = Rng::new(1234);
        (0..8)
            .map(|attempt| {
                next_retry_delay(attempt, ErrorCategory::Transient, None, &mut || {
                    rng.next_f64()
                })
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(run(), run());
    for broken in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert_eq!(
            next_retry_delay(0, ErrorCategory::Transient, None, &mut fixed(broken)),
            RetryDecision::Retry { delay: ms(750) }
        );
    }
    assert_eq!(
        next_retry_delay(0, ErrorCategory::Transient, None, &mut fixed(-3.0)),
        RetryDecision::Retry { delay: ms(500) }
    );
    assert_eq!(
        next_retry_delay(0, ErrorCategory::Transient, None, &mut fixed(7.0)),
        RetryDecision::Retry { delay: ms(1_000) }
    );
}

#[test]
fn every_category_has_a_decision_and_delays_stay_within_bounds() {
    let mut rng = Rng::new(7);
    let policy = RetryPolicy::default();
    for category in ErrorCategory::ALL {
        for attempt in 0..policy.max_attempts {
            match next_retry_delay(attempt, category, None, &mut || rng.next_f64()) {
                RetryDecision::Retry { delay } | RetryDecision::Reconcile { delay } => {
                    assert!(delay <= policy.cap, "{category} {attempt}");
                }
                RetryDecision::Stop { .. } => {}
            }
        }
    }
}
