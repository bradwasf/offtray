//! Token-bucket limiter bounds and the public-route presets.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::time::Duration;

use offtray_security::rate_limit::{
    AuthRateLimiter, PublicAuthRoute, RateLimit, TokenBucketLimiter, retry_after_secs,
};

#[test]
fn limits_bursts_and_refills_over_time() {
    let (clock, c) = support::clock();
    let rl = TokenBucketLimiter::new(RateLimit::new(3, Duration::from_secs(1)), 100, c).unwrap();
    assert!(rl.take("k").allowed);
    assert!(rl.take("k").allowed);
    let third = rl.take("k");
    assert!(third.allowed);
    assert_eq!(third.remaining, 0);
    let denied = rl.take("k");
    assert!(!denied.allowed);
    assert_eq!(denied.retry_after, Duration::from_secs(1));
    assert_eq!(retry_after_secs(&denied), 1);
    assert!(rl.take("other").allowed, "keys are independent");
    clock.advance(Duration::from_secs(1));
    assert!(rl.take("k").allowed);
    assert!(!rl.take("k").allowed);
    clock.advance(Duration::from_millis(400));
    let partial = rl.take("k");
    assert!(!partial.allowed);
    assert_eq!(partial.retry_after, Duration::from_millis(600));
    clock.advance(Duration::from_secs(100_000));
    assert_eq!(rl.take("k").remaining, 2, "capped at capacity");
}

#[test]
fn slow_refill_intervals_are_exact() {
    let (clock, c) = support::clock();
    let rl = TokenBucketLimiter::new(RateLimit::new(1, Duration::from_secs(60)), 10, c).unwrap();
    assert!(rl.take("k").allowed);
    clock.advance(Duration::from_secs(59));
    let d = rl.take("k");
    assert!(!d.allowed);
    assert_eq!(d.retry_after, Duration::from_secs(1));
    clock.advance(Duration::from_secs(1));
    assert!(rl.take("k").allowed);
}

#[test]
fn bounds_memory_with_lru_eviction() {
    let (clock, c) = support::clock();
    let limit = RateLimit::new(1, Duration::from_secs(1000));
    let rl = TokenBucketLimiter::new(limit, 100, c.clone()).unwrap();
    for i in 0..10_000 {
        rl.take(&format!("key-{i}"));
    }
    assert_eq!(rl.size(), 100);
    // A hot key that keeps being used is not evicted by a flood of new keys.
    let rl2 = TokenBucketLimiter::new(limit, 10, c).unwrap();
    assert!(rl2.take("hot").allowed);
    for i in 0..100 {
        clock.advance(Duration::from_millis(1));
        assert!(!rl2.take("hot").allowed, "round {i}");
        rl2.take(&format!("flood-{i}"));
    }
    assert_eq!(rl2.size(), 10);
    // Huge keys are truncated, not stored whole.
    rl2.take(&"x".repeat(1_000_000));
    assert_eq!(rl2.size(), 10);
}

#[test]
fn reset_forgets_a_key_and_invalid_limits_are_refused() {
    let (_, c) = support::clock();
    let rl =
        TokenBucketLimiter::new(RateLimit::new(1, Duration::from_secs(10)), 10, c.clone()).unwrap();
    assert!(rl.take("k").allowed);
    assert!(!rl.take("k").allowed);
    rl.reset("k");
    assert!(rl.take("k").allowed);
    assert!(
        TokenBucketLimiter::new(RateLimit::new(0, Duration::from_secs(1)), 10, c.clone()).is_err()
    );
    assert!(TokenBucketLimiter::new(RateLimit::new(1, Duration::ZERO), 10, c.clone()).is_err());
    assert!(TokenBucketLimiter::new(RateLimit::new(1, Duration::from_secs(1)), 0, c).is_err());
}

#[test]
fn global_limiter_bounds_distributed_guessing() {
    let (clock, c) = support::clock();
    let limiter = AuthRateLimiter::with_defaults(&c).unwrap();
    // Each attacker address stays under its own limit, the global bucket
    // (20 burst, one per 15 s) still stops the swarm.
    let mut allowed = 0;
    for i in 0..1000 {
        if limiter
            .check(PublicAuthRoute::Enroll, &format!("198.51.100.{}", i % 250))
            .allowed
        {
            allowed += 1;
        }
    }
    assert_eq!(allowed, 20);
    let d = limiter.check(PublicAuthRoute::Enroll, "203.0.113.1");
    assert!(!d.allowed);
    assert!(d.retry_after <= Duration::from_secs(15));
    clock.advance(Duration::from_secs(15));
    assert!(
        limiter
            .check(PublicAuthRoute::Enroll, "203.0.113.1")
            .allowed
    );
    // Over one hour of sustained guessing: 20 + 3600/15 = 260 attempts at most.
    let mut total = 0;
    for _ in 0..3600 {
        clock.advance(Duration::from_secs(1));
        for i in 0..5 {
            if limiter
                .check(PublicAuthRoute::Enroll, &format!("192.0.2.{i}"))
                .allowed
            {
                total += 1;
            }
        }
    }
    assert!(total <= 241, "{total}");
    // Routes are independent.
    assert!(
        limiter
            .check(PublicAuthRoute::Recovery, "192.0.2.1")
            .allowed
    );
}

#[test]
fn per_client_limit_applies_before_the_global_one() {
    let (_, c) = support::clock();
    let limiter = AuthRateLimiter::with_defaults(&c).unwrap();
    for _ in 0..5 {
        assert!(
            limiter
                .check(PublicAuthRoute::Recovery, "192.0.2.1")
                .allowed
        );
    }
    let d = limiter.check(PublicAuthRoute::Recovery, "192.0.2.1");
    assert!(!d.allowed);
    assert_eq!(d.retry_after, Duration::from_secs(60));
    // The refused request did not consume a global token: another client
    // still gets the remaining global budget (10 - 5).
    for _ in 0..5 {
        assert!(
            limiter
                .check(PublicAuthRoute::Recovery, "192.0.2.2")
                .allowed
        );
    }
    assert!(
        !limiter
            .check(PublicAuthRoute::Recovery, "192.0.2.3")
            .allowed
    );
    let (client, global) = PublicAuthRoute::BootstrapExchange.default_limits();
    assert!(client.capacity <= global.capacity);
    assert!(
        limiter
            .per_client(PublicAuthRoute::PasskeyLoginVerify)
            .is_some()
    );
}
