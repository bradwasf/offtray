//! One-time codes (the console owner-setup code and pairing codes).
//!
//! Generation, normalisation, hashing, the policies and redemption are
//! `offtray-security`'s [`CodeManager`] (the one redemption
//! implementation). This module only adapts its [`CodeStore`] port to the
//! storage crate's `one_time_codes` table. Wrong guesses burn nothing
//! (security review F-06); the public routes are rate limited.

use std::sync::Arc;

use async_trait::async_trait;
use offtray_contracts::provider::Clock;
use offtray_contracts::{Instant, SessionId};
use offtray_security::codes::{
    CodeHash, CodeManager, CodePolicy, CodePurpose, CodeRecord, CodeRedemption, CodeStore,
    normalize_code,
};
use offtray_security::{SecretString, StoreError};
use offtray_storage::repos::auth::{CodePurpose as StoredPurpose, NewOneTimeCode};
use offtray_storage::{StorageError, Store};

pub use offtray_security::codes::CodeRejection;

/// A freshly minted code. `code` is shown once and never stored.
#[derive(Debug)]
pub struct IssuedCode {
    pub code: SecretString,
    pub expires_at: Instant,
}

impl IssuedCode {
    pub fn to_pairing_code(&self) -> offtray_contracts::api::PairingCode {
        offtray_contracts::api::PairingCode {
            code: self.code.expose().to_owned(),
            expires_at: self.expires_at,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CodeError {
    #[error(transparent)]
    Code(#[from] offtray_security::codes::CodeError),
}

/// What a successful redemption grants.
#[derive(Debug, Clone)]
pub struct Redeemed {
    pub purpose: CodePurpose,
    /// The sign-in time the new session inherits (`None`: now).
    pub authenticated_at: Option<Instant>,
}

const fn stored(p: CodePurpose) -> StoredPurpose {
    match p {
        CodePurpose::OwnerSetup => StoredPurpose::OwnerSetup,
        CodePurpose::Pairing => StoredPurpose::Pairing,
    }
}

const fn security(p: StoredPurpose) -> CodePurpose {
    match p {
        StoredPurpose::OwnerSetup => CodePurpose::OwnerSetup,
        StoredPurpose::Pairing => CodePurpose::Pairing,
    }
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
struct Backend(&'static str);

fn backend(e: &StorageError) -> StoreError {
    StoreError::backend(Backend(e.code()))
}

/// [`CodeStore`] over the `one_time_codes` table.
#[derive(Debug, Clone)]
pub struct StorageCodeStore {
    store: Store,
}

#[async_trait]
impl CodeStore for StorageCodeStore {
    async fn insert(&self, record: CodeRecord) -> Result<(), StoreError> {
        let new = NewOneTimeCode {
            id: record.id,
            purpose: stored(record.purpose),
            code_hash: record.hash.as_bytes().to_vec(),
            created_at: record.created_at,
            expires_at: record.expires_at,
            created_by_session: record.created_by,
            authenticated_at: record.authenticated_at,
        };
        self.store
            .transaction(move |tx| tx.one_time_codes().insert(&new))
            .await
            .map_err(|e| match e {
                StorageError::Validation("code already exists") => StoreError::Conflict,
                other => backend(&other),
            })
    }

    async fn take(
        &self,
        hash: &CodeHash,
        purposes: &[CodePurpose],
    ) -> Result<Option<CodeRecord>, StoreError> {
        let h = hash.as_bytes().to_vec();
        let purposes: Vec<StoredPurpose> = purposes.iter().map(|p| stored(*p)).collect();
        let row = self
            .store
            .transaction(move |tx| tx.one_time_codes().take(&h, &purposes))
            .await
            .map_err(|e| backend(&e))?;
        let Some(row) = row else { return Ok(None) };
        let hash = CodeHash::from_slice(&row.code_hash)
            .ok_or_else(|| StoreError::backend(Backend("stored code hash")))?;
        Ok(Some(CodeRecord {
            id: row.id,
            purpose: security(row.purpose),
            hash,
            created_at: row.created_at,
            expires_at: row.expires_at,
            created_by: row.created_by_session,
            authenticated_at: row.authenticated_at,
        }))
    }

    async fn delete_purpose(&self, purpose: CodePurpose) -> Result<u64, StoreError> {
        let p = stored(purpose);
        self.store
            .transaction(move |tx| tx.one_time_codes().delete_purpose(p))
            .await
            .map_err(|e| backend(&e))
    }

    async fn delete_expired(&self, _now: Instant) -> Result<u64, StoreError> {
        // The store compares with its own clock (the same injected clock).
        self.store
            .transaction(|tx| tx.one_time_codes().delete_inactive())
            .await
            .map_err(|e| backend(&e))
    }
}

/// Mints and redeems one-time codes for the server.
#[derive(Debug)]
pub struct CodeService {
    manager: CodeManager,
}

impl CodeService {
    pub fn new(store: Store, clock: Arc<dyn Clock>) -> Self {
        Self {
            manager: CodeManager::new(Arc::new(StorageCodeStore { store }), clock),
        }
    }

    /// The console setup code (replaces any unused one). Print it to the
    /// server's own console only.
    pub async fn mint_owner_setup(&self) -> Result<IssuedCode, CodeError> {
        let issued = self.manager.mint_owner_setup().await?;
        Ok(IssuedCode {
            code: issued.code,
            expires_at: issued.record.expires_at,
        })
    }

    /// A pairing code; invalidates any other active pairing code.
    /// `minted_by` is `None` for a code minted on the server console.
    pub async fn mint_pairing(
        &self,
        minted_by: Option<(&SessionId, Instant)>,
    ) -> Result<IssuedCode, CodeError> {
        let issued = self.manager.mint_pairing(minted_by).await?;
        Ok(IssuedCode {
            code: issued.code,
            expires_at: issued.record.expires_at,
        })
    }

    /// Deletes every unused pairing code. Returns how many there were.
    pub async fn cancel_pairing(&self) -> Result<u64, CodeError> {
        Ok(self.manager.cancel(CodePurpose::Pairing).await?)
    }

    /// Redeems `input` as a code of `purpose`.
    pub async fn redeem(
        &self,
        input: &str,
        purpose: CodePurpose,
    ) -> Result<Result<Redeemed, CodeRejection>, CodeError> {
        Ok(match self.manager.redeem(input, &[purpose]).await? {
            CodeRedemption::Redeemed(r) => Ok(Redeemed {
                purpose: r.purpose,
                authenticated_at: r.authenticated_at,
            }),
            CodeRedemption::Rejected(r) => Err(r),
        })
    }

    /// True when `input` has the shape of an owner-setup code.
    pub fn looks_like_setup_code(input: &str) -> bool {
        normalize_code(input).is_some_and(|c| c.len() == CodePolicy::OWNER_SETUP.format.chars())
    }

    /// Removes used and expired codes.
    pub async fn prune(&self) -> Result<u64, CodeError> {
        Ok(self.manager.prune_expired().await?)
    }
}
