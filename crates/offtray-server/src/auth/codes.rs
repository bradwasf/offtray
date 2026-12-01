//! One-time codes (the console owner-setup code and pairing codes) over the
//! storage crate's `one_time_codes` table.
//!
//! Generation, normalisation, hashing and the policies come from
//! `offtray-security` (`generate_code`, `normalize_code`, `CodeHash`,
//! `CodePolicy`). Redemption uses storage's atomic `verify`, which consumes
//! a valid code and, on any failure, charges one attempt to every active
//! code of the purpose (so guessing burns the codes). The security crate's
//! `CodeManager` is not used because its store contract (`take` +
//! `record_failure`) would charge every failure twice against this table.

use std::sync::Arc;

use offtray_contracts::SessionId;
use offtray_contracts::api::PairingCode;
use offtray_contracts::provider::Clock;
use offtray_security::codes::{
    CodeHash, CodePolicy, CodePurpose as SecurityPurpose, generate_code, normalize_code,
};
use offtray_security::tokens::random_id;
use offtray_security::{SecretString, clock};
use offtray_storage::repos::auth::{CodePurpose, CodeVerification, NewOneTimeCode};
use offtray_storage::{StorageError, Store};

/// Why a code was not accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeRejection {
    /// Not a code of the accepted format.
    Malformed,
    /// Wrong, already used, or burned.
    Invalid,
    Expired,
    /// This failure burned the last active code of the purpose.
    LockedOut,
}

impl CodeRejection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::Invalid => "invalid",
            Self::Expired => "expired",
            Self::LockedOut => "locked_out",
        }
    }
}

/// A freshly minted code. `code` is shown once and never stored.
#[derive(Debug)]
pub struct IssuedCode {
    pub code: SecretString,
    pub expires_at: offtray_contracts::Instant,
}

impl IssuedCode {
    pub fn to_pairing_code(&self) -> PairingCode {
        PairingCode {
            code: self.code.expose().to_owned(),
            expires_at: self.expires_at,
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CodeError {
    #[error(transparent)]
    Storage(#[from] StorageError),
    #[error("the random number generator failed")]
    Random,
}

const fn policy(purpose: CodePurpose) -> CodePolicy {
    match purpose {
        CodePurpose::OwnerSetup => CodePolicy::OWNER_SETUP,
        CodePurpose::Pairing => CodePolicy::PAIRING,
    }
}

/// Upper bound on the loop that burns active pairing codes.
const MAX_BURN_ROUNDS: u32 = 64;

/// A hash that matches no stored code (random input), used to charge a
/// failed attempt to every active code of a purpose.
fn miss_hash() -> Result<Vec<u8>, CodeError> {
    let probe = random_id().map_err(|_| CodeError::Random)?;
    Ok(CodeHash::of_code(&format!("miss:{probe}"))
        .as_bytes()
        .to_vec())
}

/// Mints and redeems one-time codes.
#[derive(Debug, Clone)]
pub struct CodeService {
    store: Store,
    clock: Arc<dyn Clock>,
}

impl CodeService {
    pub fn new(store: Store, clock: Arc<dyn Clock>) -> Self {
        Self { store, clock }
    }

    async fn mint(
        &self,
        purpose: CodePurpose,
        created_by: Option<SessionId>,
    ) -> Result<IssuedCode, CodeError> {
        let policy = policy(purpose);
        let code = generate_code(policy.format).map_err(|_| CodeError::Random)?;
        let canonical = normalize_code(code.expose()).ok_or(CodeError::Random)?;
        let hash = CodeHash::of_code(canonical.expose()).as_bytes().to_vec();
        let expires_at = clock::add(self.clock.now(), policy.ttl);
        let miss = miss_hash()?;
        let new = NewOneTimeCode {
            purpose,
            code_hash: hash,
            expires_at,
            max_attempts: policy.max_attempts.max(1),
            created_by_session: created_by,
        };
        self.store
            .transaction(move |tx| {
                let codes = tx.one_time_codes();
                codes.delete_inactive()?;
                if purpose == CodePurpose::Pairing {
                    // One active pairing code at a time.
                    burn(&codes, purpose, &miss)?;
                }
                codes.insert(&new)
            })
            .await?;
        Ok(IssuedCode { code, expires_at })
    }

    /// The console setup code (replaces any unused one). Print it to the
    /// server's own console only.
    pub async fn mint_owner_setup(&self) -> Result<IssuedCode, CodeError> {
        self.mint(CodePurpose::OwnerSetup, None).await
    }

    /// A pairing code; invalidates any other active pairing code.
    /// `created_by` is `None` for a code minted on the server console.
    pub async fn mint_pairing(
        &self,
        created_by: Option<SessionId>,
    ) -> Result<IssuedCode, CodeError> {
        self.mint(CodePurpose::Pairing, created_by).await
    }

    /// Makes every active pairing code unusable. Returns how many there were.
    pub async fn cancel_pairing(&self) -> Result<u64, CodeError> {
        let miss = miss_hash()?;
        let n = self
            .store
            .transaction(move |tx| {
                let codes = tx.one_time_codes();
                let n = codes.active_count(CodePurpose::Pairing)?;
                burn(&codes, CodePurpose::Pairing, &miss)?;
                codes.delete_inactive()?;
                Ok::<_, StorageError>(n)
            })
            .await?;
        Ok(n)
    }

    /// Redeems `input` as a code of `purpose`. Every refusal except
    /// `Expired` is charged as a wrong attempt.
    pub async fn redeem(
        &self,
        input: &str,
        purpose: CodePurpose,
    ) -> Result<Result<(), CodeRejection>, CodeError> {
        let chars = policy(purpose).format.chars();
        let canonical = normalize_code(input).filter(|c| c.len() == chars);
        let (hash, malformed) = match canonical {
            Some(c) => (CodeHash::of_code(c.expose()).as_bytes().to_vec(), false),
            None => (miss_hash()?, true),
        };
        let (outcome, before, after) = self
            .store
            .transaction(move |tx| {
                let codes = tx.one_time_codes();
                let before = codes.active_count(purpose)?;
                let outcome = codes.verify(purpose, &hash)?;
                let after = codes.active_count(purpose)?;
                Ok::<_, StorageError>((outcome, before, after))
            })
            .await?;
        Ok(match outcome {
            CodeVerification::Accepted { .. } => Ok(()),
            CodeVerification::Expired => Err(CodeRejection::Expired),
            _ if before > 0 && after == 0 => Err(CodeRejection::LockedOut),
            _ if malformed => Err(CodeRejection::Malformed),
            _ => Err(CodeRejection::Invalid),
        })
    }

    /// True when `input` has the shape of an owner-setup code.
    pub fn looks_like_setup_code(input: &str) -> bool {
        normalize_code(input).is_some_and(|c| c.len() == CodePolicy::OWNER_SETUP.format.chars())
    }

    /// The security crate's purpose for a storage purpose (event details).
    pub const fn security_purpose(purpose: CodePurpose) -> SecurityPurpose {
        match purpose {
            CodePurpose::OwnerSetup => SecurityPurpose::OwnerSetup,
            CodePurpose::Pairing => SecurityPurpose::Pairing,
        }
    }

    /// Removes used and expired codes.
    pub async fn prune(&self) -> Result<u64, CodeError> {
        Ok(self
            .store
            .transaction(|tx| tx.one_time_codes().delete_inactive())
            .await?)
    }
}

/// Charges failed attempts until no code of `purpose` is active. Storage
/// has no "delete by purpose"; a burned code (attempts = max) can never be
/// accepted again, which is what cancelling means.
fn burn(
    codes: &offtray_storage::repos::auth::OneTimeCodesMut<'_>,
    purpose: CodePurpose,
    miss: &[u8],
) -> Result<(), StorageError> {
    let mut rounds = 0;
    while codes.active_count(purpose)? > 0 && rounds < MAX_BURN_ROUNDS {
        codes.verify(purpose, miss)?;
        rounds += 1;
    }
    Ok(())
}
