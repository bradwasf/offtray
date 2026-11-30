//! Recovery codes: a set of single-use codes shown once, stored as hashes.
//!
//! Each code is 28 characters of the [`crate::codes::CODE_ALPHABET`] in
//! seven groups of four (`XXXX-XXXX-XXXX-XXXX-XXXX-XXXX-XXXX`): 140 bits of
//! entropy. Because every code carries at least 128 bits, a fast hash is
//! enough to make a stolen database useless (no offline guessing is
//! feasible), so codes are stored as
//! `SHA-384("offtray-recovery-v1" || 0x00 || len || canonical code)` rather
//! than with Argon2id; that also keeps a sign-in attempt cheap on a public,
//! rate-limited route. Input is normalised like one-time codes
//! ([`crate::codes::normalize_code`]).
//!
//! Generating a new set atomically replaces the previous one. There is no
//! lockout (it would let an attacker lock the owner out of recovery); the
//! public route is rate limited and guessing 140 bits is hopeless.

use std::fmt;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use offtray_contracts::Instant;
use offtray_contracts::api::{RecoveryCodes, RecoveryStatus};

use crate::clock::Clock;
use crate::codes::{CodeFormat, CodeHash, generate_code, normalize_code};
use crate::error::StoreError;
use crate::secret::SecretString;
use crate::tokens::RandomError;

/// Codes per generation.
pub const RECOVERY_CODE_COUNT: usize = 10;
/// 7 groups of 4 characters: 140 bits.
pub const RECOVERY_CODE_FORMAT: CodeFormat = CodeFormat {
    groups: 7,
    group_len: 4,
};

/// At-rest hash of a recovery code.
pub fn hash_recovery_code(canonical: &str) -> CodeHash {
    CodeHash::labelled("offtray-recovery-v1", canonical)
}

/// Persistence port for recovery codes (the storage crate's
/// `recovery_codes` table, one generation at a time).
#[async_trait]
pub trait RecoveryStore: Send + Sync + fmt::Debug {
    /// Atomically replaces every stored code with a new generation.
    async fn replace(&self, generated_at: Instant, hashes: Vec<CodeHash>)
    -> Result<(), StoreError>;
    /// Atomically consumes the unused code of the current generation with
    /// this hash. True when one was consumed.
    async fn consume(&self, hash: &CodeHash, now: Instant) -> Result<bool, StoreError>;
    /// Unused codes left and when the current generation was created.
    async fn status(&self) -> Result<RecoveryStatus, StoreError>;
}

#[derive(Debug, Default)]
struct Generation {
    generated_at: Option<Instant>,
    unused: Vec<CodeHash>,
}

/// In-memory [`RecoveryStore`].
#[derive(Debug, Default)]
pub struct MemoryRecoveryStore {
    current: Mutex<Generation>,
}

impl MemoryRecoveryStore {
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl RecoveryStore for MemoryRecoveryStore {
    async fn replace(
        &self,
        generated_at: Instant,
        hashes: Vec<CodeHash>,
    ) -> Result<(), StoreError> {
        let mut g = self.current.lock().map_err(|_| StoreError::poisoned())?;
        *g = Generation {
            generated_at: Some(generated_at),
            unused: hashes,
        };
        Ok(())
    }

    async fn consume(&self, hash: &CodeHash, _now: Instant) -> Result<bool, StoreError> {
        let mut g = self.current.lock().map_err(|_| StoreError::poisoned())?;
        let before = g.unused.len();
        g.unused.retain(|h| !h.ct_eq(hash));
        Ok(g.unused.len() < before)
    }

    async fn status(&self) -> Result<RecoveryStatus, StoreError> {
        let g = self.current.lock().map_err(|_| StoreError::poisoned())?;
        Ok(RecoveryStatus {
            remaining: u64::try_from(g.unused.len()).unwrap_or(u64::MAX),
            generated_at: g.generated_at,
        })
    }
}

/// A fresh set, to be shown exactly once.
#[derive(Debug, Clone)]
pub struct GeneratedRecoveryCodes {
    pub codes: Vec<SecretString>,
    pub generated_at: Instant,
}

impl GeneratedRecoveryCodes {
    /// The contract response of `POST /auth/recovery-codes`.
    pub fn to_contract(&self) -> RecoveryCodes {
        RecoveryCodes {
            codes: self.codes.iter().map(|c| c.expose().to_owned()).collect(),
            generated_at: self.generated_at,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecoveryError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Random(#[from] RandomError),
}

pub struct RecoveryCodeManager {
    store: Arc<dyn RecoveryStore>,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for RecoveryCodeManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RecoveryCodeManager")
            .finish_non_exhaustive()
    }
}

impl RecoveryCodeManager {
    pub fn new(store: Arc<dyn RecoveryStore>, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }

    /// Generates [`RECOVERY_CODE_COUNT`] new codes, invalidating every
    /// previous one. Call only from an authenticated session.
    pub async fn generate(&self) -> Result<GeneratedRecoveryCodes, RecoveryError> {
        let now = self.clock.now();
        let mut codes = Vec::with_capacity(RECOVERY_CODE_COUNT);
        let mut hashes = Vec::with_capacity(RECOVERY_CODE_COUNT);
        while codes.len() < RECOVERY_CODE_COUNT {
            let code = generate_code(RECOVERY_CODE_FORMAT)?;
            let canonical = normalize_code(code.expose()).ok_or(RandomError)?;
            let hash = hash_recovery_code(canonical.expose());
            // A collision among 140-bit values does not happen; skip it anyway.
            if hashes.iter().any(|h: &CodeHash| h.ct_eq(&hash)) {
                continue;
            }
            hashes.push(hash);
            codes.push(code);
        }
        self.store.replace(now, hashes).await?;
        Ok(GeneratedRecoveryCodes {
            codes,
            generated_at: now,
        })
    }

    /// Consumes a code. True on success; any malformed, unknown or already
    /// used code is false.
    pub async fn redeem(&self, input: &str) -> Result<bool, RecoveryError> {
        let Some(canonical) =
            normalize_code(input).filter(|c| c.len() == RECOVERY_CODE_FORMAT.chars())
        else {
            return Ok(false);
        };
        let hash = hash_recovery_code(canonical.expose());
        Ok(self.store.consume(&hash, self.clock.now()).await?)
    }

    pub async fn status(&self) -> Result<RecoveryStatus, RecoveryError> {
        Ok(self.store.status().await?)
    }
}
