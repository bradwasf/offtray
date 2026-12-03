//! When each subscription gets its next push: at most one per window, new
//! mail counted up in between, failed sends retried with backoff a bounded
//! number of times. Pure and synchronous; time is passed in.
//!
//! The map holds at most one entry per stored subscription (entries are
//! added only for subscriptions read from storage and dropped when they go
//! away or fall idle), so it is bounded by the subscription limit.

use std::collections::HashMap;
use std::time::Duration;

use offtray_contracts::push::PushSubscriptionId;
use tokio::time::Instant;

#[derive(Debug, Default, Clone)]
struct Entry {
    /// When the last push to this subscription was accepted.
    last_sent: Option<Instant>,
    /// New messages not yet announced (0: nothing pending).
    pending: u64,
    /// When to send `pending` (`None` with nothing pending).
    due: Option<Instant>,
    /// Failed attempts of the notice now pending.
    attempts: u32,
}

/// One notice to send now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Due {
    pub id: PushSubscriptionId,
    /// New messages since the last push (at least 1).
    pub count: u64,
    /// Failed attempts so far.
    pub attempts: u32,
}

/// The per-subscription schedule.
#[derive(Debug)]
pub struct Coalescer {
    window: Duration,
    entries: HashMap<PushSubscriptionId, Entry>,
}

impl Coalescer {
    pub fn new(window: Duration) -> Self {
        Self {
            window,
            entries: HashMap::new(),
        }
    }

    /// New mail for `id`: sent now if nothing was sent within the window,
    /// else when the window ends (counts add up).
    pub fn add(&mut self, id: &PushSubscriptionId, count: u64, now: Instant) {
        let window = self.window;
        let e = self.entries.entry(id.clone()).or_default();
        e.pending = e.pending.saturating_add(count.max(1));
        if e.due.is_none() {
            e.due = Some(match e.last_sent {
                Some(t) if now < t + window => t + window,
                _ => now,
            });
        }
    }

    /// The earliest due time.
    pub fn next_due(&self) -> Option<Instant> {
        self.entries.values().filter_map(|e| e.due).min()
    }

    /// Removes and returns every notice due at `now`. Each must be settled
    /// with [`sent`](Self::sent), [`retry`](Self::retry) or dropped.
    pub fn take_due(&mut self, now: Instant) -> Vec<Due> {
        let mut out = Vec::new();
        for (id, e) in &mut self.entries {
            if e.due.is_some_and(|d| d <= now) && e.pending > 0 {
                out.push(Due {
                    id: id.clone(),
                    count: e.pending,
                    attempts: e.attempts,
                });
                e.pending = 0;
                e.due = None;
                e.attempts = 0;
            } else if e.pending == 0 {
                e.due = None;
            }
        }
        out.sort_by(|a, b| a.id.as_str().cmp(b.id.as_str()));
        out
    }

    /// The push service accepted a notice at `now`; mail that arrived
    /// meanwhile waits for the end of the new window.
    /// (The entry may have been pruned while the push was in flight.)
    pub fn sent(&mut self, id: &PushSubscriptionId, now: Instant) {
        let window = self.window;
        let e = self.entries.entry(id.clone()).or_default();
        e.last_sent = Some(now);
        if let Some(d) = e.due {
            e.due = Some(d.max(now + window));
        }
    }

    /// Puts a failed notice back, due no earlier than `at`.
    pub fn retry(&mut self, due: Due, at: Instant) {
        let e = self.entries.entry(due.id).or_default();
        e.pending = e.pending.saturating_add(due.count);
        e.attempts = due.attempts.saturating_add(1).max(e.attempts);
        e.due = Some(e.due.map_or(at, |d| d.max(at)));
    }

    /// Forgets a subscription that no longer exists.
    pub fn forget(&mut self, id: &PushSubscriptionId) {
        self.entries.remove(id);
    }

    /// Drops every pending notice (quiet hours, push switched off).
    pub fn clear_pending(&mut self) {
        for e in self.entries.values_mut() {
            e.pending = 0;
            e.due = None;
            e.attempts = 0;
        }
    }

    /// Drops entries with nothing pending whose window has passed.
    pub fn prune(&mut self, now: Instant) {
        let window = self.window;
        self.entries
            .retain(|_, e| e.pending > 0 || e.last_sent.is_some_and(|t| now < t + window));
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

/// `base * 4^attempt`, at most `cap`.
pub fn backoff(base: Duration, attempt: u32, cap: Duration) -> Duration {
    let factor = 4u32.saturating_pow(attempt.min(8));
    base.saturating_mul(factor).min(cap)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn id(s: &str) -> PushSubscriptionId {
        PushSubscriptionId::new(s).unwrap()
    }

    const W: Duration = Duration::from_secs(180);

    #[test]
    fn the_first_notice_goes_at_once_then_one_per_window() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(W);
        let a = id("a");
        c.add(&a, 2, t0);
        assert_eq!(c.next_due(), Some(t0));
        let due = c.take_due(t0);
        assert_eq!(
            due,
            [Due {
                id: a.clone(),
                count: 2,
                attempts: 0
            }]
        );
        c.sent(&a, t0);
        // Two more arrivals inside the window: one notice at its end.
        c.add(&a, 1, t0 + Duration::from_secs(10));
        c.add(&a, 3, t0 + Duration::from_secs(20));
        assert_eq!(c.next_due(), Some(t0 + W));
        assert_eq!(c.take_due(t0 + Duration::from_secs(179)).len(), 0);
        let due = c.take_due(t0 + W);
        assert_eq!(due[0].count, 4);
        // After a quiet window, the next arrival goes at once again.
        c.sent(&a, t0 + W);
        let later = t0 + W + W + Duration::from_secs(1);
        c.add(&a, 1, later);
        assert_eq!(c.next_due(), Some(later));
    }

    #[test]
    fn mail_arriving_during_a_send_waits_for_the_new_window() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(W);
        let a = id("a");
        c.add(&a, 1, t0);
        let _ = c.take_due(t0);
        c.add(&a, 1, t0 + Duration::from_secs(1)); // while in flight
        c.sent(&a, t0 + Duration::from_secs(2));
        assert_eq!(c.next_due(), Some(t0 + Duration::from_secs(2) + W));
    }

    #[test]
    fn a_send_settled_after_pruning_still_starts_the_window() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(W);
        let a = id("a");
        c.add(&a, 1, t0);
        let _ = c.take_due(t0);
        c.prune(t0); // the worker prunes while the push is in flight
        c.sent(&a, t0);
        c.add(&a, 1, t0 + Duration::from_secs(1));
        assert_eq!(c.next_due(), Some(t0 + W));
    }

    #[test]
    fn retries_keep_the_count_and_respect_the_later_time() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(W);
        let a = id("a");
        c.add(&a, 2, t0);
        let d = c.take_due(t0).remove(0);
        c.add(&a, 1, t0); // arrives while failing
        c.retry(d, t0 + Duration::from_secs(60));
        assert_eq!(c.next_due(), Some(t0 + Duration::from_secs(60)));
        let d = c.take_due(t0 + Duration::from_secs(60)).remove(0);
        assert_eq!((d.count, d.attempts), (3, 1));
    }

    #[test]
    fn clearing_forgetting_and_pruning_bound_the_map() {
        let t0 = Instant::now();
        let mut c = Coalescer::new(W);
        c.add(&id("a"), 1, t0);
        c.add(&id("b"), 1, t0);
        c.clear_pending();
        assert_eq!(c.take_due(t0).len(), 0);
        assert_eq!(c.next_due(), None);
        c.forget(&id("a"));
        c.prune(t0);
        assert_eq!(c.len(), 0);
        c.add(&id("c"), 1, t0);
        let _ = c.take_due(t0);
        c.sent(&id("c"), t0);
        c.prune(t0 + Duration::from_secs(1));
        assert_eq!(c.len(), 1, "inside its window");
        c.prune(t0 + W);
        assert_eq!(c.len(), 0);
    }

    #[test]
    fn backoff_grows_and_is_capped() {
        let base = Duration::from_secs(30);
        let cap = Duration::from_mins(30);
        assert_eq!(backoff(base, 0, cap), base);
        assert_eq!(backoff(base, 1, cap), Duration::from_mins(2));
        assert_eq!(backoff(base, 2, cap), Duration::from_mins(8));
        assert_eq!(backoff(base, 3, cap), cap);
        assert_eq!(backoff(base, 30, cap), cap);
    }
}
