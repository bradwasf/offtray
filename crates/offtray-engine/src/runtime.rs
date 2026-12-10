//! One account at run time: its adapter (built from the stored config and
//! the credentials in the secret store), the lock that serializes provider
//! writes with sync commits, wake signals and task handles.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::capabilities::ProviderKind;
use offtray_contracts::ids::AccountId;
use offtray_contracts::provider::{
    AdapterContext, CancellationToken, CredentialSink, ProviderAdapter, ProviderError,
    ProviderFactory, SecretJson, SecretKey,
};
use offtray_security::SecretString;
use offtray_security::secret_store::SecretStore;
use offtray_storage::StoreAdapterState;
use offtray_storage::repos::sync::SyncStatePatch;
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::shared::{Shared, account_alias, credentials_key};

#[derive(Default)]
struct AdapterSlot {
    adapter: Option<Arc<dyn ProviderAdapter>>,
    connected: bool,
}

pub(crate) struct AccountRuntime {
    pub id: AccountId,
    pub alias: String,
    pub kind: ProviderKind,
    factory: Arc<dyn ProviderFactory>,
    slot: tokio::sync::Mutex<AdapterSlot>,
    /// Held while a provider mutation is applied and its outcome committed,
    /// and while a sync batch is pulled and committed: a batch can never
    /// interleave with a half-recorded mutation.
    pub provider_lock: tokio::sync::Mutex<()>,
    pub wake_sync: Notify,
    pub wake_mutations: Notify,
    /// Wakes the drafts worker (provider draft saves, deletes, reconciliation).
    pub wake_drafts: Notify,
    /// Set when sync caught up: provider drafts are reconciled next round.
    pub drafts_reconcile: AtomicBool,
    pub cancel: CancellationToken,
    pub paused: AtomicBool,
    /// Set by the credential sink and by explicit retries: rebuild the
    /// adapter from the secret store before the next call.
    pub rebuild: AtomicBool,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}

impl fmt::Debug for AccountRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountRuntime")
            .field("alias", &self.alias)
            .field("kind", &self.kind)
            .finish_non_exhaustive()
    }
}

impl AccountRuntime {
    pub(crate) fn new(
        id: AccountId,
        factory: Arc<dyn ProviderFactory>,
        paused: bool,
        parent: &CancellationToken,
    ) -> Arc<Self> {
        Arc::new(Self {
            alias: account_alias(&id),
            kind: factory.kind(),
            id,
            factory,
            slot: tokio::sync::Mutex::new(AdapterSlot::default()),
            provider_lock: tokio::sync::Mutex::new(()),
            wake_sync: Notify::new(),
            wake_mutations: Notify::new(),
            wake_drafts: Notify::new(),
            drafts_reconcile: AtomicBool::new(false),
            cancel: parent.child_token(),
            paused: AtomicBool::new(paused),
            rebuild: AtomicBool::new(false),
            tasks: Mutex::new(Vec::new()),
        })
    }

    pub(crate) fn is_paused(&self) -> bool {
        self.paused.load(Ordering::SeqCst)
    }

    pub(crate) fn push_task(&self, handle: JoinHandle<()>) {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(handle);
    }

    /// The adapter, built and connected on demand.
    pub(crate) async fn adapter(
        self: &Arc<Self>,
        shared: &Shared,
        cancel: &CancellationToken,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        let mut slot = self.slot.lock().await;
        if self.rebuild.swap(false, Ordering::SeqCst)
            && let Some(old) = slot.adapter.take()
        {
            slot.connected = false;
            disconnect_quietly(shared, &old).await;
        }
        let adapter = if let Some(a) = &slot.adapter {
            Arc::clone(a)
        } else {
            let a = self.build_adapter(shared).await?;
            slot.adapter = Some(Arc::clone(&a));
            a
        };
        if !slot.connected {
            let started = std::time::Instant::now();
            crate::shared::with_timeout(shared, cancel, |t| {
                let a = Arc::clone(&adapter);
                async move { a.connect(&t).await }
            })
            .await?;
            slot.connected = true;
            tracing::debug!(
                event = "provider_connected",
                account = %self.alias,
                ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
            );
            let tls = adapter.tls_info();
            shared
                .update_sync_state(
                    &self.id,
                    SyncStatePatch {
                        tls: Some(tls),
                        ..SyncStatePatch::default()
                    },
                )
                .await;
        }
        Ok(adapter)
    }

    /// The next call reconnects (after an error the connection may be gone).
    pub(crate) async fn mark_disconnected(&self) {
        self.slot.lock().await.connected = false;
    }

    async fn build_adapter(
        self: &Arc<Self>,
        shared: &Shared,
    ) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        let id = self.id.clone();
        let record = shared
            .store
            .read(move |rx| rx.accounts().get(&id))
            .await
            .map_err(|_| ProviderError::transient("The local store is unavailable."))?
            .ok_or_else(|| ProviderError::permanent("The account no longer exists."))?;
        let key = credentials_key(&self.id)
            .map_err(|_| ProviderError::permanent("The account id cannot name a secret."))?;
        let credentials = load_credentials(shared.secrets.as_ref(), &key).await?;
        let ctx = AdapterContext {
            account_alias: self.alias.clone(),
            config: record.config,
            credentials,
            credential_sink: Arc::new(EngineCredentialSink {
                secrets: Arc::clone(&shared.secrets),
                key,
                runtime: Arc::downgrade(self),
            }),
            state: Arc::new(StoreAdapterState::new(
                shared.store.clone(),
                self.id.clone(),
            )),
            clock: Arc::clone(&shared.clock),
        };
        self.factory.create_adapter(ctx)
    }

    /// Cancels the account's tasks, waits for them and disconnects.
    pub(crate) async fn shutdown(&self, shared: &Shared) {
        self.cancel.cancel();
        let handles: Vec<JoinHandle<()>> =
            std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        for h in handles {
            if let Err(e) = h.await
                && e.is_panic()
            {
                tracing::error!(event = "account_task_panicked", account = %self.alias);
            }
        }
        let adapter = {
            let mut slot = self.slot.lock().await;
            slot.connected = false;
            slot.adapter.take()
        };
        if let Some(a) = adapter {
            disconnect_quietly(shared, &a).await;
        }
    }

    /// Wakes every worker of this account.
    pub(crate) fn wake_all(&self) {
        self.wake_sync.notify_one();
        self.wake_mutations.notify_one();
        self.wake_drafts.notify_one();
    }
}

/// Best-effort disconnect, bounded in time.
pub(crate) async fn disconnect_quietly(_shared: &Shared, adapter: &Arc<dyn ProviderAdapter>) {
    let token = CancellationToken::new();
    let t2 = token.clone();
    let a = Arc::clone(adapter);
    let fut = async move { a.disconnect(&t2).await };
    if tokio::time::timeout(Duration::from_secs(10), fut)
        .await
        .is_err()
    {
        token.cancel();
        tracing::warn!(event = "provider_disconnect_timeout");
    }
}

pub(crate) async fn load_credentials(
    secrets: &dyn SecretStore,
    key: &SecretKey,
) -> Result<SecretJson, ProviderError> {
    match secrets.get(key).await {
        Ok(Some(v)) => serde_json::from_str::<serde_json::Value>(v.expose())
            .map(SecretJson::new)
            .map_err(|_| ProviderError::auth("The stored credentials are unreadable.")),
        Ok(None) => Ok(SecretJson::new(serde_json::json!({}))),
        Err(_) => Err(ProviderError::transient("The secret store is unavailable.")
            .with_diagnostic("secret_store")),
    }
}

pub(crate) async fn store_credentials(
    secrets: &dyn SecretStore,
    key: &SecretKey,
    credentials: &SecretJson,
) -> Result<(), ProviderError> {
    let text = serde_json::to_string(credentials.expose())
        .map_err(|_| ProviderError::permanent("The credentials cannot be stored."))?;
    secrets
        .set(key, &SecretString::new(text))
        .await
        .map_err(|_| {
            ProviderError::transient("The secret store is unavailable.")
                .with_diagnostic("secret_store")
        })
}

/// Persists rotated credentials in the secret store (never the database).
struct EngineCredentialSink {
    secrets: Arc<dyn SecretStore>,
    key: SecretKey,
    runtime: Weak<AccountRuntime>,
}

impl fmt::Debug for EngineCredentialSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EngineCredentialSink")
            .finish_non_exhaustive()
    }
}

#[async_trait]
impl CredentialSink for EngineCredentialSink {
    async fn save(&self, credentials: SecretJson) -> Result<(), ProviderError> {
        store_credentials(self.secrets.as_ref(), &self.key, &credentials).await?;
        if let Some(rt) = self.runtime.upgrade() {
            tracing::info!(event = "credentials_rotated", account = %rt.alias);
            // Credentials changed: a worker parked on `auth_required` retries.
            rt.wake_all();
        }
        Ok(())
    }
}
