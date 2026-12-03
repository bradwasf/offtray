//! Web Push "New email" notifications for the owner's browsers and Home
//! Screen web apps (see `docs/features/notifications.md`).
//!
//! - The VAPID key pair is generated on first enable. Its private half is
//!   kept in the secret store under [`VAPID_SECRET`]; the public half is
//!   stored in `push_settings` and served to signed-in clients. A lost or
//!   replaced private key removes every subscription (they were made for
//!   the old key and can never be delivered).
//! - Subscriptions belong to a device session (storage: deleted with it,
//!   removed when it is revoked, moved when it is rotated). Delivery also
//!   skips and removes a subscription whose session is no longer live.
//! - Trigger: the engine's `new_mail` event (new unread inbox mail found by
//!   incremental sync; never initial sync or backfill). Coalesced per
//!   subscription ([`schedule`]): at most one push per window, the count
//!   aggregated. Muted accounts, the master switch and quiet hours (in the
//!   owner's timezone) are applied when mail arrives and again when the
//!   notice is due; mail arriving in quiet hours is not announced later.
//! - The payload is `{"v":1,"kind":"new_mail"[,"count":n]}` (the count only
//!   with `includeCount`) or `{"v":1,"kind":"test"}`; `offtray-push`
//!   encrypts and pads it.
//! - Outcomes: 404/410 delete the subscription; 429 waits for
//!   `Retry-After` (default one minute); 5xx and transport failures back
//!   off (30 s x 4^n, at most 30 min); after [`PushConfig::max_attempts`]
//!   the notice is dropped. 413 and other refusals drop the notice.
//! - Nothing here logs an endpoint, a key or mail metadata.

pub mod schedule;

use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::StreamExt;
use offtray_contracts::domain::QuietHours;
use offtray_contracts::events::ServerEvent;
use offtray_contracts::provider::{Clock, SecretKey};
use offtray_contracts::push::{PushPreferences, PushServiceName, PushSubscriptionId};
use offtray_contracts::{AccountId, Instant, SessionId};
use offtray_push::{
    Delivery, PushEndpoint, PushPayload, PushService as Service, PushTransport, SubscriptionKeys,
    TransportError, VapidKey, build_request, classify,
};
use offtray_security::SecretString;
use offtray_security::rate_limit::{InvalidRateLimit, RateLimit, TokenBucketLimiter};
use offtray_security::secret_store::{SecretStore, SecretStoreError};
use offtray_storage::repos::push::PushSubscriptionRecord;
use offtray_storage::{StorageError, Store};
use tokio::sync::broadcast::{self, error::RecvError};
use tokio::task::JoinHandle;

use self::schedule::{Coalescer, Due, backoff};
use crate::state::AppState;

/// Secret-store name of the VAPID private key.
pub const VAPID_SECRET: &str = "push/vapid";

/// Tunables (the defaults are the production values; tests shorten them).
#[derive(Debug, Clone, Copy)]
pub struct PushConfig {
    /// At most one push per subscription per window.
    pub window: Duration,
    /// Most subscriptions in total (one per device session).
    pub max_devices: u64,
    /// First retry delay after a 5xx or transport failure.
    pub retry_base: Duration,
    /// Longest retry delay.
    pub retry_cap: Duration,
    /// Delay after a 429 without `Retry-After`.
    pub rate_limited_delay: Duration,
    /// Attempts per notice before it is dropped.
    pub max_attempts: u32,
    /// Pushes in flight at once.
    pub concurrency: usize,
}

impl Default for PushConfig {
    fn default() -> Self {
        Self {
            window: Duration::from_mins(3),
            max_devices: 20,
            retry_base: Duration::from_secs(30),
            retry_cap: Duration::from_mins(30),
            rate_limited_delay: Duration::from_mins(1),
            max_attempts: 4,
            concurrency: 4,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PushError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("the secret store failed")]
    Secrets(#[from] SecretStoreError),
    #[error("the VAPID key could not be created")]
    Key,
}

/// What happened to one push.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Delivered,
    /// The subscription is gone (404/410, or its stored data is unusable)
    /// and was deleted.
    Removed,
    /// Refused for good (413, other 4xx, a request that could not be built).
    Refused,
    /// 429: try again after this long (if given).
    RateLimited(Option<Duration>),
    /// 5xx or no answer: try again later.
    Transient,
    /// The server is shutting down.
    Cancelled,
}

/// The installed push service, reachable from handlers through
/// [`AppState::push`].
#[derive(Debug, Default)]
pub struct PushHandle {
    service: OnceLock<Arc<PushService>>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl PushHandle {
    /// The service, unless push was not installed (routes then answer
    /// `unavailable`).
    pub fn get(&self) -> Option<&Arc<PushService>> {
        self.service.get()
    }

    /// Waits for the delivery worker to end (after shutdown was signalled).
    pub async fn stop(&self) {
        let worker = self
            .worker
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        if let Some(w) = worker {
            let _ = w.await;
        }
    }
}

/// The push service.
pub struct PushService {
    secrets: Arc<dyn SecretStore>,
    transport: Arc<dyn PushTransport>,
    clock: Arc<dyn Clock>,
    config: PushConfig,
    key: tokio::sync::Mutex<Option<Arc<VapidKey>>>,
    schedule: Mutex<Coalescer>,
    test_limit: TokenBucketLimiter,
}

impl std::fmt::Debug for PushService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PushService")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Installs push on a started server and starts its delivery worker
/// (ends on shutdown). `false` if it was already installed.
pub fn install(
    state: &Arc<AppState>,
    secrets: Arc<dyn SecretStore>,
    transport: Arc<dyn PushTransport>,
    config: PushConfig,
) -> Result<bool, InvalidRateLimit> {
    let clock = Arc::clone(&state.auth.clock);
    let service = Arc::new(PushService {
        secrets,
        transport,
        test_limit: TokenBucketLimiter::new(
            RateLimit::new(3, Duration::from_secs(20)),
            64,
            Arc::clone(&clock),
        )?,
        clock,
        config,
        key: tokio::sync::Mutex::new(None),
        schedule: Mutex::new(Coalescer::new(config.window)),
    });
    if state.push.service.set(Arc::clone(&service)).is_err() {
        return Ok(false);
    }
    // Subscribe before returning so no event after install is missed.
    let events = state.engine.subscribe();
    let worker = tokio::spawn(run(Arc::clone(state), service, events));
    *state
        .push
        .worker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(worker);
    Ok(true)
}

/// [`install`] with the production transport (Rustls with AWS-LC, system
/// roots and resolver) and defaults. Logs and leaves push off on failure.
pub fn install_default(state: &Arc<AppState>, secrets: Arc<dyn SecretStore>) {
    let Ok(transport) = offtray_push::HttpsTransport::new() else {
        tracing::warn!(target: "offtray_server::push", "push notifications are off: TLS could not be set up");
        return;
    };
    if install(state, secrets, Arc::new(transport), PushConfig::default()).is_err() {
        tracing::warn!(target: "offtray_server::push", "push notifications are off: invalid limits");
    }
}

/// Whether `now` is inside `quiet` in `timezone` (an unknown timezone reads
/// as UTC; `start == end` means none). Same rule as the desktop notifier.
pub fn in_quiet_hours(quiet: Option<QuietHours>, timezone: &str, now: Instant) -> bool {
    let Some(q) = quiet else { return false };
    if q.start == q.end {
        return false;
    }
    let tz =
        offtray_mail::time::time_zone(timezone).or_else(|_| offtray_mail::time::time_zone("UTC"));
    let Ok(tz) = tz else { return false };
    let Some(parts) = offtray_mail::time::zoned_parts(now, &tz) else {
        return false;
    };
    let h = u8::try_from(parts.hour).unwrap_or(0);
    if q.start < q.end {
        (q.start..q.end).contains(&h)
    } else {
        h >= q.start || h < q.end
    }
}

/// The contract name of a push service.
pub const fn service_name(s: Service) -> PushServiceName {
    match s {
        Service::Apple => PushServiceName::Apple,
        Service::Google => PushServiceName::Google,
        Service::Mozilla => PushServiceName::Mozilla,
        Service::Microsoft => PushServiceName::Microsoft,
    }
}

fn lock(m: &Mutex<Coalescer>) -> std::sync::MutexGuard<'_, Coalescer> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl PushService {
    pub const fn config(&self) -> &PushConfig {
        &self.config
    }

    /// The VAPID key; created (and stored) when missing if `create`.
    pub async fn key(
        &self,
        store: &Store,
        create: bool,
    ) -> Result<Option<Arc<VapidKey>>, PushError> {
        let mut cached = self.key.lock().await;
        if let Some(k) = cached.as_ref() {
            return Ok(Some(Arc::clone(k)));
        }
        let name = SecretKey::new(VAPID_SECRET).map_err(|_| PushError::Key)?;
        let loaded = match self.secrets.get(&name).await? {
            Some(s) => {
                if let Ok(k) = VapidKey::from_secret(s.expose()) {
                    Some(k)
                } else {
                    tracing::warn!(target: "offtray_server::push", "the stored VAPID key is unusable; a new one is made on the next enable");
                    None
                }
            }
            None => None,
        };
        let key = match loaded {
            Some(k) => k,
            None if create => {
                let k = VapidKey::generate().map_err(|_| PushError::Key)?;
                let secret = k.to_secret();
                self.secrets
                    .set(&name, &SecretString::new(String::clone(&secret)))
                    .await?;
                tracing::info!(target: "offtray_server::push", "created the VAPID key");
                k
            }
            None => return Ok(None),
        };
        let public = key.public_key().to_owned();
        store
            .transaction(move |tx| {
                if tx.push_settings().vapid_public_key()?.as_deref() != Some(public.as_str()) {
                    // Subscriptions made for another key cannot be delivered.
                    let n = tx.push_subscriptions().delete_all()?;
                    if n > 0 {
                        tracing::info!(target: "offtray_server::push", removed = n, "the VAPID key changed; removed the subscriptions made for the old one");
                    }
                    tx.push_settings().set_vapid_public_key(Some(&public))?;
                }
                Ok::<_, StorageError>(())
            })
            .await?;
        let key = Arc::new(key);
        *cached = Some(Arc::clone(&key));
        Ok(Some(key))
    }

    /// Takes one token of the test-push limit for `session`.
    pub fn allow_test(&self, session: &SessionId) -> Result<(), u64> {
        let d = self.test_limit.take(session.as_str());
        if d.allowed {
            Ok(())
        } else {
            Err(offtray_security::rate_limit::retry_after_secs(&d))
        }
    }

    /// Forgets the schedule of a deleted subscription.
    pub fn forget(&self, id: &PushSubscriptionId) {
        lock(&self.schedule).forget(id);
    }

    /// Sends `payload` to one subscription and records the result (deleting
    /// the subscription when the push service says it is gone).
    pub async fn send(
        &self,
        state: &AppState,
        key: &VapidKey,
        record: &PushSubscriptionRecord,
        payload: PushPayload,
    ) -> Outcome {
        let parsed = PushEndpoint::parse(&record.endpoint).and_then(|e| {
            SubscriptionKeys::from_bytes(record.p256dh.clone(), record.auth.clone()).map(|k| (e, k))
        });
        let Ok((endpoint, keys)) = parsed else {
            self.remove(state, &record.id).await;
            return Outcome::Removed;
        };
        let now_unix = u64::try_from(self.clock.now().as_millis() / 1000).unwrap_or(0);
        let Ok(request) = build_request(&endpoint, &keys, key, payload, now_unix) else {
            tracing::warn!(target: "offtray_server::push", "a push could not be built");
            return Outcome::Refused;
        };
        let service = record.service.as_str();
        let outcome = match self.transport.send(request, &state.shutdown).await {
            Ok(resp) => match classify(resp.status, resp.retry_after) {
                Delivery::Delivered => Outcome::Delivered,
                Delivery::Gone => Outcome::Removed,
                Delivery::TooManyRequests(after) => Outcome::RateLimited(after),
                Delivery::Retry(status) => {
                    tracing::info!(target: "offtray_server::push", service, status, "the push service failed; will retry");
                    Outcome::Transient
                }
                Delivery::TooLarge | Delivery::Rejected(_) => {
                    tracing::warn!(target: "offtray_server::push", service, status = resp.status, "the push service refused a push");
                    Outcome::Refused
                }
            },
            Err(TransportError::Cancelled) => return Outcome::Cancelled,
            Err(e) => {
                tracing::info!(target: "offtray_server::push", service, error = e.code(), "a push could not be delivered; will retry");
                Outcome::Transient
            }
        };
        match outcome {
            Outcome::Removed => self.remove(state, &record.id).await,
            Outcome::Delivered => self.record(state, &record.id, true).await,
            _ => self.record(state, &record.id, false).await,
        }
        outcome
    }

    async fn remove(&self, state: &AppState, id: &PushSubscriptionId) {
        self.forget(id);
        let id = id.clone();
        if let Err(e) = state
            .store
            .transaction(move |tx| tx.push_subscriptions().delete(&id))
            .await
        {
            tracing::warn!(target: "offtray_server::push", storage = e.code(), "could not delete a push subscription");
        } else {
            tracing::info!(target: "offtray_server::push", "removed a push subscription the push service no longer knows");
        }
    }

    async fn record(&self, state: &AppState, id: &PushSubscriptionId, ok: bool) {
        let id = id.clone();
        let _ = state
            .store
            .transaction(move |tx| tx.push_subscriptions().record_delivery(&id, ok))
            .await;
    }

    /// Preferences and the owner's timezone.
    async fn preferences(state: &AppState) -> Option<(PushPreferences, String)> {
        state
            .store
            .read(|rx| {
                Ok::<_, StorageError>((
                    rx.push_settings().preferences()?,
                    rx.preferences().get()?.timezone,
                ))
            })
            .await
            .ok()
    }

    async fn on_new_mail(&self, state: &AppState, account: &AccountId, count: u64) {
        let Some((prefs, tz)) = Self::preferences(state).await else {
            return;
        };
        if !prefs.notifies(account) || in_quiet_hours(prefs.quiet_hours, &tz, self.clock.now()) {
            return;
        }
        let Ok(subs) = state.store.read(|rx| rx.push_subscriptions().list()).await else {
            return;
        };
        let now = tokio::time::Instant::now();
        let mut s = lock(&self.schedule);
        for sub in subs {
            s.add(&sub.id, count, now);
        }
    }

    /// Sends every notice that is due.
    async fn deliver_due(&self, state: &AppState) {
        let now = tokio::time::Instant::now();
        let due = {
            let mut s = lock(&self.schedule);
            let due = s.take_due(now);
            s.prune(now);
            due
        };
        if due.is_empty() {
            return;
        }
        let Some((prefs, tz)) = Self::preferences(state).await else {
            return;
        };
        if !prefs.enabled || in_quiet_hours(prefs.quiet_hours, &tz, self.clock.now()) {
            lock(&self.schedule).clear_pending();
            return;
        }
        let Ok(Some(key)) = self.key(&state.store, false).await else {
            return;
        };
        let include_count = prefs.include_count;
        futures_util::stream::iter(due)
            .map(|d| self.deliver(state, &key, d, include_count))
            .buffer_unordered(self.config.concurrency.max(1))
            .collect::<Vec<()>>()
            .await;
    }

    async fn deliver(&self, state: &AppState, key: &VapidKey, due: Due, include_count: bool) {
        let id = due.id.clone();
        let record = state
            .store
            .read(move |rx| rx.push_subscriptions().get(&id))
            .await;
        let record = match record {
            Ok(Some(r)) => r,
            Ok(None) => {
                self.forget(&due.id);
                return;
            }
            Err(_) => return,
        };
        if !state.auth.session_alive(&record.session_id).await {
            self.remove(state, &record.id).await;
            return;
        }
        let payload = PushPayload::NewMail {
            count: include_count.then_some(due.count),
        };
        let outcome = self.send(state, key, &record, payload).await;
        let now = tokio::time::Instant::now();
        let retry_at = match outcome {
            Outcome::Delivered => {
                lock(&self.schedule).sent(&due.id, now);
                return;
            }
            Outcome::Removed | Outcome::Refused | Outcome::Cancelled => return,
            Outcome::RateLimited(after) => now + after.unwrap_or(self.config.rate_limited_delay),
            Outcome::Transient => {
                now + backoff(self.config.retry_base, due.attempts, self.config.retry_cap)
            }
        };
        if due.attempts.saturating_add(1) >= self.config.max_attempts {
            tracing::info!(target: "offtray_server::push", "gave up on a push after repeated failures");
            return;
        }
        lock(&self.schedule).retry(due, retry_at);
    }
}

/// The delivery worker: engine events in, pushes out, until shutdown.
async fn run(
    state: Arc<AppState>,
    service: Arc<PushService>,
    mut events: broadcast::Receiver<ServerEvent>,
) {
    loop {
        let next = lock(&service.schedule).next_due();
        let sleep = async move {
            match next {
                Some(at) => tokio::time::sleep_until(at).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            biased;
            () = state.shutdown.cancelled() => return,
            r = events.recv() => match r {
                Ok(ServerEvent::NewMail { account_id, count }) => {
                    service.on_new_mail(&state, &account_id, count).await;
                }
                Ok(_) => {}
                Err(RecvError::Lagged(_)) => {
                    tracing::debug!(target: "offtray_server::push", "missed engine events");
                }
                Err(RecvError::Closed) => return,
            },
            () = sleep => service.deliver_due(&state).await,
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn quiet_hours_use_the_owner_timezone_and_wrap_midnight() {
        // 2026-01-01T23:30:00Z
        let late = Instant::from_millis(1_767_310_200_000).unwrap();
        assert!(!in_quiet_hours(None, "UTC", late));
        let night = Some(QuietHours { start: 22, end: 7 });
        assert!(in_quiet_hours(night, "UTC", late));
        assert!(!in_quiet_hours(
            Some(QuietHours { start: 8, end: 18 }),
            "UTC",
            late
        ));
        // 08:30 in Tokyo
        assert!(in_quiet_hours(
            Some(QuietHours { start: 8, end: 18 }),
            "Asia/Tokyo",
            late
        ));
        assert!(!in_quiet_hours(night, "Asia/Tokyo", late));
        assert!(!in_quiet_hours(
            Some(QuietHours { start: 5, end: 5 }),
            "UTC",
            late
        ));
        // Unknown timezone: UTC.
        assert!(in_quiet_hours(night, "Not/AZone", late));
    }
}
