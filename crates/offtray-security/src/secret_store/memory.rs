use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use offtray_contracts::provider::SecretKey;

use super::{SecretStore, SecretStoreError, check_value};
use crate::secret::SecretString;

/// In-memory [`SecretStore`] for tests and demo mode.
#[derive(Debug, Default)]
pub struct MemorySecretStore {
    values: Mutex<HashMap<SecretKey, SecretString>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<SecretKey, SecretString>> {
        self.values
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl SecretStore for MemorySecretStore {
    async fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretStoreError> {
        Ok(self.lock().get(key).cloned())
    }

    async fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretStoreError> {
        check_value(value.expose())?;
        self.lock().insert(key.clone(), value.clone());
        Ok(())
    }

    async fn delete(&self, key: &SecretKey) -> Result<(), SecretStoreError> {
        self.lock().remove(key);
        Ok(())
    }
}
