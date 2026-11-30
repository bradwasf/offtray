//! [`AdapterStateStore`] backed by the store, for handing to provider adapters.

use async_trait::async_trait;
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::ids::AccountId;
use offtray_contracts::provider::{AdapterStateStore, ProviderError};

use crate::error::StorageError;
use crate::store::Store;

/// Small adapter-private durable state of one account, stored encrypted in
/// the database and purged with the account.
#[derive(Debug, Clone)]
pub struct StoreAdapterState {
    store: Store,
    account: AccountId,
}

impl StoreAdapterState {
    pub fn new(store: Store, account: AccountId) -> Self {
        Self { store, account }
    }
}

fn provider_error(e: &StorageError) -> ProviderError {
    // Display-safe: storage errors carry no content.
    ProviderError::new(ErrorCategory::Transient, format!("adapter state: {e}"))
}

#[async_trait]
impl AdapterStateStore for StoreAdapterState {
    async fn load(&self) -> Result<Option<String>, ProviderError> {
        let account = self.account.clone();
        self.store
            .read(move |rx| rx.adapter_state().get(&account))
            .await
            .map_err(|e| provider_error(&e))
    }

    async fn save(&self, value: String) -> Result<(), ProviderError> {
        let account = self.account.clone();
        self.store
            .transaction(move |tx| tx.adapter_state().set(&account, &value))
            .await
            .map_err(|e| provider_error(&e))
    }
}
