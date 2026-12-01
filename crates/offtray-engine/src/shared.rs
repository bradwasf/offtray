//! State shared by the engine facade and its tasks.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use offtray_contracts::capabilities::ProviderKind;
use offtray_contracts::domain::{Preferences, SyncState};
use offtray_contracts::ids::{AccountId, Instant};
use offtray_contracts::provider::{
    CancellationToken, Clock, ProviderError, ProviderFactory, SecretKey,
};
use offtray_security::secret_store::SecretStore;
use offtray_storage::repos::sync::SyncStatePatch;
use offtray_storage::{StorageError, Store};
use tokio::sync::{Notify, Semaphore};
use tokio::task::JoinHandle;

use crate::EngineOptions;
use crate::error::{self, Result};
use crate::events::EventHub;
use crate::oauth::OAuthRegistry;
use crate::runtime::AccountRuntime;
use crate::time::{Sleep, Timer, TokioTimer, after};

/// Global tasks and the root cancellation token of one run (`start`..`stop`).
#[derive(Debug, Default)]
pub(crate) struct Lifecycle {
    pub started: bool,
    pub root: Option<CancellationToken>,
    pub tasks: Vec<JoinHandle<()>>,
}

#[derive(Debug)]
pub(crate) struct Shared {
    pub store: Store,
    pub secrets: Arc<dyn SecretStore>,
    pub factories: Vec<Arc<dyn ProviderFactory>>,
    pub clock: Arc<dyn Clock>,
    pub timer: Arc<dyn Timer>,
    pub options: EngineOptions,
    pub events: EventHub,
    pub oauth: OAuthRegistry,
    accounts: Mutex<HashMap<AccountId, Arc<AccountRuntime>>>,
    pub lifecycle: Mutex<Lifecycle>,
    /// Serializes `start`, `stop`, account creation and removal.
    pub admin: tokio::sync::Mutex<()>,
    pub wake_snoozes: Notify,
    pub wake_sends: Notify,
    pub wake_prefetch: Notify,
    pub fetch_slots: Semaphore,
    pub prefetch_slots: Arc<Semaphore>,
    pub send_slots: Arc<Semaphore>,
    unread_cache: Mutex<Option<u64>>,
    /// Sanitized HTML of recently opened messages.
    pub html_cache: crate::html_cache::HtmlCache,
    /// Bounded, single-flight parse and sanitize work (F-10).
    pub body_work: Arc<crate::body_work::BodyWork>,
}

impl Shared {
    pub(crate) fn new(deps: crate::EngineDeps) -> Self {
        let options = deps.options;
        let timer = options
            .timer
            .clone()
            .unwrap_or_else(|| Arc::new(TokioTimer::new(Arc::clone(&deps.clock))));
        Self {
            store: deps.store,
            secrets: deps.secrets,
            factories: deps.providers,
            clock: deps.clock,
            timer,
            events: EventHub::new(options.event_capacity),
            oauth: OAuthRegistry::new(options.oauth_ttl, options.max_pending_oauth),
            accounts: Mutex::new(HashMap::new()),
            lifecycle: Mutex::new(Lifecycle::default()),
            admin: tokio::sync::Mutex::new(()),
            wake_snoozes: Notify::new(),
            wake_sends: Notify::new(),
            wake_prefetch: Notify::new(),
            fetch_slots: Semaphore::new(options.fetch_concurrency.clamp(1, 64)),
            prefetch_slots: Arc::new(Semaphore::new(options.prefetch_concurrency.clamp(1, 16))),
            send_slots: Arc::new(Semaphore::new(options.send_concurrency.clamp(1, 16))),
            unread_cache: Mutex::new(None),
            html_cache: crate::html_cache::HtmlCache::default(),
            body_work: Arc::new(crate::body_work::BodyWork::new(
                options.body_workers,
                options.body_queue,
            )),
            options,
        }
    }

    pub(crate) fn now(&self) -> Instant {
        self.clock.now()
    }

    pub(crate) fn sleep(&self, d: Duration) -> Sleep {
        self.timer.sleep_until(after(self.now(), d))
    }

    pub(crate) fn sleep_until(&self, at: Instant) -> Sleep {
        self.timer.sleep_until(at)
    }

    /* ------------------------------------------------------------ registry */

    fn registry(&self) -> MutexGuard<'_, HashMap<AccountId, Arc<AccountRuntime>>> {
        self.accounts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn runtime(&self, account: &AccountId) -> Option<Arc<AccountRuntime>> {
        self.registry().get(account).cloned()
    }

    pub(crate) fn runtimes(&self) -> Vec<Arc<AccountRuntime>> {
        let mut v: Vec<_> = self.registry().values().cloned().collect();
        v.sort_by(|a, b| a.id.cmp(&b.id));
        v
    }

    pub(crate) fn insert_runtime(&self, rt: Arc<AccountRuntime>) {
        self.registry().insert(rt.id.clone(), rt);
    }

    pub(crate) fn take_runtime(&self, account: &AccountId) -> Option<Arc<AccountRuntime>> {
        self.registry().remove(account)
    }

    pub(crate) fn take_all_runtimes(&self) -> Vec<Arc<AccountRuntime>> {
        self.registry().drain().map(|(_, v)| v).collect()
    }

    pub(crate) fn root_token(&self) -> Option<CancellationToken> {
        self.lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .root
            .clone()
    }

    pub(crate) fn is_started(&self) -> bool {
        self.lifecycle
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .started
    }

    /* ----------------------------------------------------------- providers */

    pub(crate) fn factory(&self, kind: ProviderKind) -> Option<Arc<dyn ProviderFactory>> {
        self.factories.iter().find(|f| f.kind() == kind).cloned()
    }

    /* -------------------------------------------------------------- store */

    pub(crate) async fn preferences(&self) -> Result<Preferences> {
        Ok(self.store.read(|rx| rx.preferences().get()).await?)
    }

    /// Writes sync-state fields and publishes the resulting state.
    pub(crate) async fn update_sync_state(&self, account: &AccountId, patch: SyncStatePatch) {
        let a = account.clone();
        let r = self
            .store
            .transaction(move |tx| {
                tx.sync().update(&a, &patch)?;
                tx.sync().state(&a)
            })
            .await;
        match r {
            Ok(state) => self.events.sync(account, state),
            Err(StorageError::NotFound(_) | StorageError::Closed) => {}
            Err(e) => {
                tracing::warn!(event = "sync_state_write_failed", code = e.code());
            }
        }
    }

    pub(crate) async fn publish_sync_state(&self, account: &AccountId) {
        let a = account.clone();
        if let Ok(state) = self.store.read(move |rx| rx.sync().state(&a)).await {
            self.events.sync(account, state);
        }
    }

    pub(crate) async fn sync_state(&self, account: &AccountId) -> Option<SyncState> {
        let a = account.clone();
        self.store.read(move |rx| rx.sync().state(&a)).await.ok()
    }

    /* ------------------------------------------------------------ caches */

    pub(crate) fn invalidate_counts(&self) {
        *self
            .unread_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(crate) async fn unread_inbox_count(&self) -> Result<u64> {
        if let Some(n) = *self
            .unread_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
        {
            return Ok(n);
        }
        let counts = self.store.view_counts().await?;
        let n = counts
            .unified
            .get(&offtray_contracts::api::ViewId::Inbox)
            .copied()
            .unwrap_or(0);
        *self
            .unread_cache
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(n);
        Ok(n)
    }
}

/// Name of an account's credentials in the secret store.
///
/// Secret names allow only lower-case letters, while an `AccountId` may
/// contain both cases (`[A-Za-z0-9_-]`, 1-64). Lower-casing is injective only
/// for ids without lower-case letters, which is every id storage mints (ULIDs
/// are upper-case Crockford base32), so those keep the established name
/// `account/<id lower-cased>/credentials` (existing installations keep their
/// secrets). Any other valid id is named by a digest under a separate prefix
/// (`account-h/<hex>/credentials`) that no lower-cased id can produce, so two
/// distinct ids can never share a secret.
pub(crate) fn credentials_key(account: &AccountId) -> Result<SecretKey> {
    let id = account.as_str();
    let name = if id.bytes().any(|b| b.is_ascii_lowercase()) {
        let digest = offtray_security::tokens::sha384(id.as_bytes());
        let hex = digest[..24]
            .iter()
            .fold(String::with_capacity(48), |mut out, b| {
                use std::fmt::Write as _;
                let _ = write!(out, "{b:02x}");
                out
            });
        format!("account-h/{hex}/credentials")
    } else {
        format!("account/{}/credentials", id.to_ascii_lowercase())
    };
    SecretKey::new(name).map_err(|_| error::internal("The account id cannot name a secret."))
}

/// An opaque, stable alias of an account for logs (never the address).
pub(crate) fn account_alias(account: &AccountId) -> String {
    let digest = offtray_security::tokens::sha384(account.as_str().as_bytes());
    let enc = offtray_security::tokens::b64url(&digest);
    format!("acct-{}", enc.chars().take(8).collect::<String>())
}

/// A uniform sample in [0, 1) from the CSPRNG (retry jitter).
pub(crate) fn random_unit() -> f64 {
    let mut b = [0u8; 8];
    if offtray_security::tokens::fill_random(&mut b).is_err() {
        return 0.5;
    }
    let v = u64::from_le_bytes(b) >> 11;
    #[allow(clippy::cast_precision_loss)]
    let out = v as f64 / (1u64 << 53) as f64;
    out
}

/// Runs a provider call with the engine's call timeout: on expiry the call's
/// token is cancelled and the call's own (cancelled) result is returned as a
/// transient timeout.
pub(crate) async fn with_timeout<T, F, Fut>(
    shared: &Shared,
    parent: &CancellationToken,
    call: F,
) -> std::result::Result<T, ProviderError>
where
    F: FnOnce(CancellationToken) -> Fut,
    Fut: std::future::Future<Output = std::result::Result<T, ProviderError>>,
{
    let token = parent.child_token();
    let fut = call(token.clone());
    let mut fut = std::pin::pin!(fut);
    let deadline = shared.sleep(shared.options.provider_call_timeout);
    tokio::select! {
        biased;
        r = &mut fut => r,
        () = deadline => {
            token.cancel();
            match fut.await {
                Err(e) if e.is_cancelled() && !parent.is_cancelled() => Err(
                    ProviderError::transient("The provider did not answer in time.")
                        .with_diagnostic("engine_timeout"),
                ),
                other => other,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn credential_names_are_injective_for_every_valid_account_id() {
        let id = |s: &str| AccountId::new(s).unwrap();
        // Storage-minted ids keep their established names.
        assert_eq!(
            credentials_key(&id("01JK3V7Q9ZACCT000000000001"))
                .unwrap()
                .as_ref(),
            "account/01jk3v7q9zacct000000000001/credentials"
        );
        // Ids differing only by case never share a name.
        let names: std::collections::HashSet<String> =
            ["Ab", "AB", "ab", "aB", "a-b", "A-B", "a_b"]
                .iter()
                .map(|s| credentials_key(&id(s)).unwrap().as_ref().to_owned())
                .collect();
        assert_eq!(names.len(), 7);
        // The longest valid ids still make a valid name.
        assert!(credentials_key(&id(&"z".repeat(64))).is_ok());
        assert!(credentials_key(&id(&"Z".repeat(64))).is_ok());
        assert!(credentials_key(&id(&"_".repeat(64))).is_ok());
    }
}
