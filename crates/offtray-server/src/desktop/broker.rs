//! The secret store of desktop host mode: every `get`/`set`/`delete` is
//! proxied to the desktop app over the stdio pipe (`secret.get/set/delete`
//! with a request id; the app answers `secret.result`), which keeps the
//! values in the macOS Keychain.
//!
//! Concurrency-safe: each request has its own id and a one-shot reply
//! slot; at most [`MAX_IN_FLIGHT`] requests are outstanding; each waits at
//! most [`REQUEST_TIMEOUT`]. A reply for an unknown or expired id is
//! ignored. When the pipe closes, every waiting request fails.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::provider::SecretKey;
use offtray_ipc::{
    RequestId, SecretDelete, SecretGet, SecretResult, SecretSet, SecretValue, ServerToShell,
};
use offtray_security::SecretString;
use offtray_security::secret_store::{SecretStore, SecretStoreError};
use tokio::sync::{Semaphore, mpsc, oneshot};

/// Longest wait for the app's answer (a Keychain prompt may be showing).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// Most requests waiting for an answer at once.
pub const MAX_IN_FLIGHT: usize = 16;

fn broker_error(what: &'static str) -> SecretStoreError {
    SecretStoreError::Io {
        operation: "desktop secret broker",
        source: std::io::Error::other(what),
    }
}

type Pending = Mutex<HashMap<i64, oneshot::Sender<SecretResult>>>;

/// Removes a pending entry when the waiting request goes away.
struct PendingGuard<'a> {
    pending: &'a Pending,
    id: i64,
}

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.id);
    }
}

/// [`SecretStore`] over the pipe.
#[derive(Debug)]
pub struct SecretBroker {
    out: mpsc::Sender<ServerToShell>,
    next_id: AtomicI64,
    pending: Arc<Pending>,
    gate: Semaphore,
    timeout: Duration,
}

impl SecretBroker {
    pub fn new(out: mpsc::Sender<ServerToShell>) -> Self {
        Self::with_timeout(out, REQUEST_TIMEOUT)
    }

    pub fn with_timeout(out: mpsc::Sender<ServerToShell>, timeout: Duration) -> Self {
        Self {
            out,
            next_id: AtomicI64::new(1),
            pending: Arc::new(Mutex::new(HashMap::new())),
            gate: Semaphore::new(MAX_IN_FLIGHT),
            timeout,
        }
    }

    /// Delivers the app's answer to the request waiting for it.
    pub fn deliver(&self, result: SecretResult) {
        let slot = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&result.id.get());
        if let Some(tx) = slot {
            let _ = tx.send(result);
        } else {
            tracing::debug!(target: "offtray_server::desktop", "secret result for an unknown request");
        }
    }

    /// Fails every waiting request (the pipe closed).
    pub fn close(&self) {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clear();
    }

    async fn request(
        &self,
        make: impl FnOnce(RequestId) -> ServerToShell,
    ) -> Result<SecretResult, SecretStoreError> {
        let _permit = self
            .gate
            .acquire()
            .await
            .map_err(|_| broker_error("closed"))?;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let request_id = RequestId::new(id).map_err(|_| broker_error("request ids exhausted"))?;
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id, tx);
        let _guard = PendingGuard {
            pending: &self.pending,
            id,
        };
        self.out
            .send(make(request_id))
            .await
            .map_err(|_| broker_error("the desktop pipe is closed"))?;
        match tokio::time::timeout(self.timeout, rx).await {
            Ok(Ok(result)) => Ok(result),
            Ok(Err(_)) => Err(broker_error("the desktop pipe is closed")),
            Err(_) => Err(broker_error("the desktop app did not answer in time")),
        }
    }

    fn key(key: &SecretKey) -> Result<offtray_ipc::SecretKey, SecretStoreError> {
        offtray_ipc::SecretKey::new(key.as_str()).map_err(|_| broker_error("invalid secret key"))
    }
}

#[async_trait]
impl SecretStore for SecretBroker {
    async fn get(&self, key: &SecretKey) -> Result<Option<SecretString>, SecretStoreError> {
        let key = Self::key(key)?;
        let r = self
            .request(|id| ServerToShell::SecretGet(SecretGet { id, key }))
            .await?;
        if !r.ok {
            return Err(broker_error("the desktop app refused the request"));
        }
        Ok(r.value.map(|v| SecretString::new(v.expose().to_owned())))
    }

    async fn set(&self, key: &SecretKey, value: &SecretString) -> Result<(), SecretStoreError> {
        let key = Self::key(key)?;
        let value = SecretValue::new(value.expose().to_owned())
            .map_err(|_| SecretStoreError::ValueTooLarge)?;
        let r = self
            .request(|id| ServerToShell::SecretSet(SecretSet { id, key, value }))
            .await?;
        if r.ok {
            Ok(())
        } else {
            Err(broker_error("the desktop app refused the request"))
        }
    }

    async fn delete(&self, key: &SecretKey) -> Result<(), SecretStoreError> {
        let key = Self::key(key)?;
        let r = self
            .request(|id| ServerToShell::SecretDelete(SecretDelete { id, key }))
            .await?;
        if r.ok {
            Ok(())
        } else {
            Err(broker_error("the desktop app refused the request"))
        }
    }
}
