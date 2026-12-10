//! Failure injection: errors per operation with a chosen category and
//! `Retry-After`, "after N calls" and "this many times", latency, stalls,
//! partial failure of bulk mutations, ambiguous sends and ambiguous draft
//! saves.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::provider::ProviderError;
use tokio::sync::watch;

/// An adapter operation, for failure injection and call counting.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Operation {
    Connect,
    ListMailboxes,
    ListIdentities,
    Sync,
    FetchRaw,
    Mutate,
    SaveDraft,
    DeleteDraft,
    Send,
    WaitForChanges,
}

impl Operation {
    pub const ALL: [Self; 10] = [
        Self::Connect,
        Self::ListMailboxes,
        Self::ListIdentities,
        Self::Sync,
        Self::FetchRaw,
        Self::Mutate,
        Self::SaveDraft,
        Self::DeleteDraft,
        Self::Send,
        Self::WaitForChanges,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::ListMailboxes => "list_mailboxes",
            Self::ListIdentities => "list_identities",
            Self::Sync => "sync",
            Self::FetchRaw => "fetch_raw",
            Self::Mutate => "mutate",
            Self::SaveDraft => "save_draft",
            Self::DeleteDraft => "delete_draft",
            Self::Send => "send",
            Self::WaitForChanges => "wait_for_changes",
        }
    }
}

/// One injected failure rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FailureRule {
    /// Operation to fail; `None` matches every operation.
    pub operation: Option<Operation>,
    pub category: ErrorCategory,
    pub retry_after: Option<Duration>,
    /// Let this many matching calls succeed before failing.
    pub after_calls: u32,
    /// How many calls fail once triggered; `None` fails every later call.
    pub times: Option<u32>,
    /// Redacted diagnostic; defaults to `injected:<operation>`.
    pub diagnostic: Option<String>,
}

impl FailureRule {
    /// Fails the next call of `operation` once with `category`.
    pub fn new(operation: Operation, category: ErrorCategory) -> Self {
        Self {
            operation: Some(operation),
            category,
            retry_after: None,
            after_calls: 0,
            times: Some(1),
            diagnostic: None,
        }
    }

    /// Fails the next call of any operation once with `category`.
    pub fn any(category: ErrorCategory) -> Self {
        Self {
            operation: None,
            ..Self::new(Operation::Connect, category)
        }
    }

    #[must_use]
    pub fn retry_after(mut self, d: Duration) -> Self {
        self.retry_after = Some(d);
        self
    }

    #[must_use]
    pub fn after_calls(mut self, n: u32) -> Self {
        self.after_calls = n;
        self
    }

    #[must_use]
    pub fn times(mut self, n: u32) -> Self {
        self.times = Some(n);
        self
    }

    #[must_use]
    pub fn always(mut self) -> Self {
        self.times = None;
        self
    }
}

/// Fails some items of the next bulk mutation(s).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PartialFailure {
    /// Fail exactly these keys.
    pub keys: Vec<String>,
    /// Or fail every n-th item (1-based) of each targeted mutation.
    pub every: Option<usize>,
    pub category: ErrorCategory,
    /// Number of mutate calls this applies to.
    pub times: u32,
}

/// Handle of an injected rule, for [`FailureInjector::remove`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RuleId(u64);

#[derive(Debug)]
struct ActiveRule {
    id: u64,
    rule: FailureRule,
    seen: u32,
    failed: u32,
}

#[derive(Debug, Default)]
struct Inner {
    rules: Vec<ActiveRule>,
    latency: HashMap<Option<Operation>, Duration>,
    partial: Vec<(PartialFailure, u32)>,
    ambiguous_sends: u32,
    ambiguous_draft_saves: u32,
    stalled: HashMap<Operation, u32>,
    calls: HashMap<Operation, u64>,
    next_id: u64,
}

/// Failure injection for one mock server. Cheap to clone (shared state).
#[derive(Debug, Clone)]
pub struct FailureInjector {
    inner: Arc<Mutex<Inner>>,
    stall_changed: Arc<watch::Sender<u64>>,
}

impl Default for FailureInjector {
    fn default() -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner::default())),
            stall_changed: Arc::new(watch::Sender::new(0)),
        }
    }
}

/// While held, calls of the stalled operation hang (until cancelled).
/// Dropping it, or [`StallGuard::release`], lets them continue.
#[derive(Debug)]
#[must_use = "the stall ends when the guard is dropped"]
pub struct StallGuard {
    injector: FailureInjector,
    operation: Operation,
    released: bool,
}

impl StallGuard {
    pub fn release(mut self) {
        self.end();
    }

    fn end(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        {
            let mut inner = self.injector.lock();
            if let Some(n) = inner.stalled.get_mut(&self.operation) {
                *n = n.saturating_sub(1);
            }
        }
        self.injector.stall_changed.send_modify(|v| *v += 1);
    }
}

impl Drop for StallGuard {
    fn drop(&mut self) {
        self.end();
    }
}

impl FailureInjector {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn inject(&self, rule: FailureRule) -> RuleId {
        let mut inner = self.lock();
        let id = inner.next_id;
        inner.next_id += 1;
        inner.rules.push(ActiveRule {
            id,
            rule,
            seen: 0,
            failed: 0,
        });
        RuleId(id)
    }

    pub fn remove(&self, id: RuleId) {
        self.lock().rules.retain(|r| r.id != id.0);
    }

    /// Removes every rule, latency, partial failure and pending ambiguous send.
    pub fn clear(&self) {
        let mut inner = self.lock();
        inner.rules.clear();
        inner.latency.clear();
        inner.partial.clear();
        inner.ambiguous_sends = 0;
        inner.ambiguous_draft_saves = 0;
    }

    /// Delays every call of `operation` (`None`: all operations) by `delay`
    /// on the server's clock. `Duration::ZERO` removes it.
    pub fn set_latency(&self, operation: Option<Operation>, delay: Duration) {
        let mut inner = self.lock();
        if delay.is_zero() {
            inner.latency.remove(&operation);
        } else {
            inner.latency.insert(operation, delay);
        }
    }

    pub(crate) fn latency_for(&self, operation: Operation) -> Duration {
        let inner = self.lock();
        let specific = inner.latency.get(&Some(operation)).copied();
        let all = inner.latency.get(&None).copied();
        specific.unwrap_or_default().max(all.unwrap_or_default())
    }

    pub fn fail_mutation_items(&self, spec: PartialFailure) {
        self.lock().partial.push((spec, 0));
    }

    /// The next `count` sends are accepted by the provider but reported as
    /// `unknown` (connection lost after submission).
    pub fn ambiguous_next_send(&self, count: u32) {
        self.lock().ambiguous_sends += count;
    }

    /// The next `count` draft saves store the draft (replacing as asked) but
    /// fail with category `ambiguous`, as if the connection dropped before
    /// the answer arrived.
    pub fn ambiguous_next_draft_save(&self, count: u32) {
        self.lock().ambiguous_draft_saves += count;
    }

    /// Makes calls of `operation` hang until the guard is released.
    pub fn stall(&self, operation: Operation) -> StallGuard {
        *self.lock().stalled.entry(operation).or_insert(0) += 1;
        self.stall_changed.send_modify(|v| *v += 1);
        StallGuard {
            injector: self.clone(),
            operation,
            released: false,
        }
    }

    pub(crate) fn is_stalled(&self, operation: Operation) -> bool {
        self.lock().stalled.get(&operation).copied().unwrap_or(0) > 0
    }

    pub(crate) fn stall_watch(&self) -> watch::Receiver<u64> {
        self.stall_changed.subscribe()
    }

    /// Calls of `operation` seen so far (including failed and gated ones).
    pub fn calls(&self, operation: Operation) -> u64 {
        self.lock().calls.get(&operation).copied().unwrap_or(0)
    }

    /// Records one call of `operation`; returns the injected error, if any.
    pub(crate) fn check(&self, operation: Operation) -> Option<ProviderError> {
        let mut inner = self.lock();
        *inner.calls.entry(operation).or_insert(0) += 1;
        for active in &mut inner.rules {
            if active.rule.operation.is_some_and(|o| o != operation) {
                continue;
            }
            active.seen += 1;
            if active.seen <= active.rule.after_calls {
                continue;
            }
            if active.rule.times.is_some_and(|t| active.failed >= t) {
                continue;
            }
            active.failed += 1;
            let mut error = ProviderError::new(
                active.rule.category,
                format!("Injected failure ({}).", operation.as_str()),
            )
            .with_diagnostic(
                active
                    .rule
                    .diagnostic
                    .clone()
                    .unwrap_or_else(|| format!("injected:{}", operation.as_str())),
            );
            error.retry_after = active.rule.retry_after;
            return Some(error);
        }
        None
    }

    /// For one bulk mutation: which item (by key and 0-based index) fails.
    pub(crate) fn partial_failure(&self) -> Option<PartialFailure> {
        let mut inner = self.lock();
        let slot = inner
            .partial
            .iter_mut()
            .find(|(spec, used)| *used < spec.times)?;
        slot.1 += 1;
        Some(slot.0.clone())
    }

    pub(crate) fn take_ambiguous_draft_save(&self) -> bool {
        let mut inner = self.lock();
        if inner.ambiguous_draft_saves == 0 {
            return false;
        }
        inner.ambiguous_draft_saves -= 1;
        true
    }

    pub(crate) fn take_ambiguous_send(&self) -> bool {
        let mut inner = self.lock();
        if inner.ambiguous_sends == 0 {
            return false;
        }
        inner.ambiguous_sends -= 1;
        true
    }
}

impl PartialFailure {
    pub(crate) fn category_for(&self, key: &str, index: usize) -> Option<ErrorCategory> {
        if self.keys.iter().any(|k| k == key) {
            return Some(self.category);
        }
        match self.every {
            Some(n) if n > 0 && (index + 1).is_multiple_of(n) => Some(self.category),
            _ => None,
        }
    }
}
