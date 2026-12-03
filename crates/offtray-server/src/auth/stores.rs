//! The persistence traits of `offtray-security`, implemented over the
//! storage crate's authentication tables. Storage stores the records the
//! security layer creates exactly as given (ids, times), so nothing has to
//! be read back. Storage revokes sessions (`revoked_at`) instead of deleting
//! them; a revoked session is reported as absent here.

use std::sync::Arc;

use async_trait::async_trait;
use offtray_contracts::api::RecoveryStatus;
use offtray_contracts::{Instant, SessionId};
use offtray_security::Key32;
use offtray_security::StoreError;
use offtray_security::codes::CodeHash;
use offtray_security::passkeys::{CredentialUse, PasskeyRecord, PasskeyStore, StoredCredential};
use offtray_security::recovery::RecoveryStore;
use offtray_security::sessions::{SessionRecord, SessionStore};
use offtray_security::tokens::TokenHash;
use offtray_storage::repos::auth::{
    NewPasskey, NewSession, PasskeyRecord as StoredPasskey, SessionRecord as StoredSession,
};
use offtray_storage::{StorageError, Store};

/// A storage failure as the security crate sees it. Never carries values.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Backend(&'static str);

fn backend(e: &StorageError) -> StoreError {
    StoreError::backend(Backend(e.code()))
}

fn corrupt(what: &'static str) -> StoreError {
    StoreError::backend(Backend(what))
}

/// Converts a stored session; `None` when revoked.
fn session_from(row: StoredSession) -> Result<Option<SessionRecord>, StoreError> {
    if row.revoked_at.is_some() {
        return Ok(None);
    }
    let token_hash = TokenHash::from_slice(&row.token_hash).ok_or(corrupt("session token hash"))?;
    let csrf_secret = Key32::from_slice(&row.csrf_secret).ok_or(corrupt("session csrf secret"))?;
    Ok(Some(SessionRecord {
        id: row.id,
        token_hash,
        csrf_secret,
        kind: row.kind,
        device_name: row.device_name,
        created_at: row.created_at,
        authenticated_at: row.authenticated_at,
        last_seen_at: row.last_seen_at,
        expires_at: row.expires_at,
    }))
}

fn new_session(record: &SessionRecord) -> NewSession {
    NewSession {
        id: record.id.clone(),
        created_at: record.created_at,
        authenticated_at: record.authenticated_at,
        token_hash: record.token_hash.as_bytes().to_vec(),
        csrf_secret: record.csrf_secret.expose().to_vec(),
        kind: record.kind,
        device_name: record.device_name.clone(),
        expires_at: record.expires_at,
    }
}

/// `sessions` table.
#[derive(Debug, Clone)]
pub struct StorageSessionStore {
    store: Store,
}

impl StorageSessionStore {
    pub fn new(store: Store) -> Arc<Self> {
        Arc::new(Self { store })
    }
}

#[async_trait]
impl SessionStore for StorageSessionStore {
    async fn insert(&self, record: SessionRecord) -> Result<(), StoreError> {
        let new = new_session(&record);
        self.store
            .transaction(move |tx| tx.sessions().insert(&new).map(|_| ()))
            .await
            .map_err(|e| backend(&e))
    }

    async fn find_by_token_hash(
        &self,
        token_hash: &TokenHash,
    ) -> Result<Option<SessionRecord>, StoreError> {
        let hash = token_hash.as_bytes().to_vec();
        let row = self
            .store
            .read(move |rx| rx.sessions().find_by_token_hash(&hash))
            .await
            .map_err(|e| backend(&e))?;
        match row {
            Some(row) => session_from(row),
            None => Ok(None),
        }
    }

    async fn find_by_id(&self, id: &SessionId) -> Result<Option<SessionRecord>, StoreError> {
        let id = id.clone();
        let row = self
            .store
            .read(move |rx| rx.sessions().get(&id))
            .await
            .map_err(|e| backend(&e))?;
        match row {
            Some(row) => session_from(row),
            None => Ok(None),
        }
    }

    async fn touch(&self, id: &SessionId, _last_seen_at: Instant) -> Result<(), StoreError> {
        // The store stamps its own clock (the same injected clock).
        let id = id.clone();
        self.store
            .transaction(move |tx| tx.sessions().touch(&id, None).map(|_| ()))
            .await
            .map_err(|e| backend(&e))
    }

    async fn replace(&self, old: &SessionId, new: SessionRecord) -> Result<bool, StoreError> {
        let old = old.clone();
        let new = new_session(&new);
        self.store
            .transaction(move |tx| {
                // Web Push subscriptions follow the session to its
                // successor; revoking the old one would delete them.
                if tx
                    .sessions()
                    .get(&old)?
                    .is_none_or(|s| s.revoked_at.is_some())
                {
                    return Ok(false);
                }
                tx.sessions().insert(&new)?;
                tx.push_subscriptions().move_session(&old, &new.id)?;
                tx.sessions().revoke(&old)
            })
            .await
            .map_err(|e| backend(&e))
    }

    async fn delete(&self, id: &SessionId) -> Result<bool, StoreError> {
        let id = id.clone();
        self.store
            .transaction(move |tx| tx.sessions().revoke(&id))
            .await
            .map_err(|e| backend(&e))
    }

    async fn delete_all_except(&self, keep: Option<&SessionId>) -> Result<u64, StoreError> {
        let keep = keep.cloned();
        self.store
            .transaction(move |tx| tx.sessions().revoke_all(keep.as_ref()))
            .await
            .map_err(|e| backend(&e))
    }

    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError> {
        let rows = self
            .store
            .read(|rx| rx.sessions().list_active())
            .await
            .map_err(|e| backend(&e))?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            if let Some(s) = session_from(row)? {
                out.push(s);
            }
        }
        Ok(out)
    }

    async fn delete_expired(&self, _now: Instant) -> Result<u64, StoreError> {
        self.store
            .transaction(|tx| tx.sessions().delete_inactive())
            .await
            .map_err(|e| backend(&e))
    }
}

/// `recovery_codes` table.
#[derive(Debug, Clone)]
pub struct StorageRecoveryStore {
    store: Store,
}

impl StorageRecoveryStore {
    pub fn new(store: Store) -> Arc<Self> {
        Arc::new(Self { store })
    }
}

#[async_trait]
impl RecoveryStore for StorageRecoveryStore {
    async fn replace(
        &self,
        _generated_at: Instant,
        hashes: Vec<CodeHash>,
    ) -> Result<(), StoreError> {
        let hashes: Vec<Vec<u8>> = hashes.iter().map(|h| h.as_bytes().to_vec()).collect();
        self.store
            .transaction(move |tx| tx.recovery_codes().replace(&hashes).map(|_| ()))
            .await
            .map_err(|e| backend(&e))
    }

    async fn consume(&self, hash: &CodeHash, _now: Instant) -> Result<bool, StoreError> {
        let hash = hash.as_bytes().to_vec();
        self.store
            .transaction(move |tx| tx.recovery_codes().consume(&hash))
            .await
            .map_err(|e| backend(&e))
    }

    async fn status(&self) -> Result<RecoveryStatus, StoreError> {
        self.store
            .read(|rx| rx.recovery_codes().status())
            .await
            .map_err(|e| backend(&e))
    }
}

fn passkey_from(row: StoredPasskey) -> Result<PasskeyRecord, StoreError> {
    let credential = StoredCredential::from_bytes(&row.credential)
        .ok_or(corrupt("stored passkey credential"))?;
    Ok(PasskeyRecord {
        id: row.id,
        credential_id: row.credential_id,
        name: row.name,
        created_at: row.created_at,
        last_used_at: row.last_used_at,
        credential,
    })
}

/// `passkeys` table.
#[derive(Debug, Clone)]
pub struct StoragePasskeyStore {
    store: Store,
}

impl StoragePasskeyStore {
    pub fn new(store: Store) -> Arc<Self> {
        Arc::new(Self { store })
    }
}

#[async_trait]
impl PasskeyStore for StoragePasskeyStore {
    async fn insert(&self, record: PasskeyRecord) -> Result<(), StoreError> {
        let new = NewPasskey {
            id: record.id.clone(),
            credential_id: record.credential_id.clone(),
            credential: record.credential.to_bytes(),
            name: record.name.clone(),
        };
        self.store
            .transaction(move |tx| tx.passkeys().insert(&new).map(|_| ()))
            .await
            .map_err(|e| match e {
                StorageError::Validation("credential already registered") => StoreError::Conflict,
                other => backend(&other),
            })
    }

    async fn find_by_credential_id(
        &self,
        credential_id: &[u8],
    ) -> Result<Option<PasskeyRecord>, StoreError> {
        let id = credential_id.to_vec();
        let row = self
            .store
            .read(move |rx| rx.passkeys().by_credential_id(&id))
            .await
            .map_err(|e| backend(&e))?;
        row.map(passkey_from).transpose()
    }

    async fn list(&self) -> Result<Vec<PasskeyRecord>, StoreError> {
        let rows = self
            .store
            .read(|rx| rx.passkeys().list())
            .await
            .map_err(|e| backend(&e))?;
        rows.into_iter().map(passkey_from).collect()
    }

    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        let id = id.to_owned();
        self.store
            .transaction(move |tx| tx.passkeys().delete(&id))
            .await
            .map_err(|e| backend(&e))
    }

    /// Compare-and-set in one write transaction: the stored counter must
    /// still equal `expected_counter`.
    async fn record_use(
        &self,
        id: &str,
        expected_counter: u32,
        update: CredentialUse,
    ) -> Result<bool, StoreError> {
        let id = id.to_owned();
        let bytes = update.credential.to_bytes();
        self.store
            .transaction(move |tx| {
                let Some(row) = tx.passkeys().get(&id)? else {
                    return Ok(false);
                };
                let Some(current) = StoredCredential::from_bytes(&row.credential) else {
                    return Ok(false);
                };
                if current.counter != expected_counter {
                    return Ok(false);
                }
                // Compare-and-set on the stored bytes: a concurrent use wins once.
                tx.passkeys()
                    .replace_credential_if(&id, &row.credential, &bytes)
            })
            .await
            .map_err(|e| backend(&e))
    }
}
