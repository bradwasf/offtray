//! One-time enrolment codes: the console owner-setup code and pairing codes.
//!
//! # Format and entropy
//!
//! Codes use Crockford's base32 alphabet `0123456789ABCDEFGHJKMNPQRSTVWXYZ`
//! (no `I`, `L`, `O`, `U`): 32 symbols, so every character carries exactly
//! 5 bits and generation needs no rejection sampling (`byte & 31` of a
//! uniformly random byte is uniform). Codes are shown in groups of four
//! separated by `-`, e.g. `K7QF-2M9X-TD4P`.
//!
//! | Purpose       | Characters | Entropy  | Lifetime   | Wrong attempts before the code is burned |
//! | ------------- | ---------- | -------- | ---------- | ---------------------------------------- |
//! | `owner_setup` | 20 (5x4)   | 100 bits | 24 hours   | 10                                       |
//! | `pairing`     | 12 (3x4)   | 60 bits  | 10 minutes | 5                                        |
//!
//! An attacker gets at most `max_attempts` guesses per code before it is
//! burned, so the success probability per code is at most
//! `max_attempts / 2^bits` (5 / 2^60 ≈ 4e-18 for pairing), independent of the
//! rate limiter, which additionally bounds the total number of codes an
//! attacker can burn.
//!
//! # Input normalisation
//!
//! [`normalize_code`]: ASCII letters are upper-cased, `-`, spaces and tabs
//! are ignored, and the Crockford look-alikes `O` → `0`, `I`/`L` → `1` are
//! mapped. Anything else (including `U` and non-ASCII) makes the input
//! malformed.
//!
//! # Storage
//!
//! Only `SHA-384("offtray-code-v1" || 0x00 || len || canonical code)` is
//! stored. A code is consumed atomically by [`CodeStore::take`] (single use)
//! and verified again in constant time.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::api::PairingCode;
use offtray_contracts::{Instant, SessionId};

use crate::clock::{self, Clock};
use crate::error::StoreError;
use crate::secret::SecretString;
use crate::tokens::{RandomError, TokenHash, fill_random, random_id, sha384_labelled};

/// Crockford base32 without the ambiguous letters I, L, O and U.
pub const CODE_ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
/// Bits of entropy per code character.
pub const BITS_PER_CHAR: u32 = 5;

/// What a one-time code is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodePurpose {
    /// Printed on the server console at first run; enrols the owner's first device.
    OwnerSetup,
    /// Minted by a signed-in device; enrols another device.
    Pairing,
}

impl CodePurpose {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::OwnerSetup => "owner_setup",
            Self::Pairing => "pairing",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "owner_setup" => Some(Self::OwnerSetup),
            "pairing" => Some(Self::Pairing),
            _ => None,
        }
    }
}

/// Shape of a code: `groups` groups of `group_len` characters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodeFormat {
    pub groups: usize,
    pub group_len: usize,
}

impl CodeFormat {
    pub const fn chars(self) -> usize {
        self.groups * self.group_len
    }

    /// Bits of entropy of a uniformly generated code.
    pub const fn entropy_bits(self) -> u32 {
        // At most a few dozen characters: the cast cannot truncate.
        #[allow(clippy::cast_possible_truncation)]
        let chars = self.chars() as u32;
        chars * BITS_PER_CHAR
    }

    /// Displayed length including the separators.
    pub const fn display_len(self) -> usize {
        self.chars() + self.groups.saturating_sub(1)
    }
}

/// Lifetime and lockout of one code purpose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodePolicy {
    pub format: CodeFormat,
    pub ttl: Duration,
    /// Wrong attempts (against any active code of the purpose) after which
    /// the code is burned.
    pub max_attempts: u32,
}

impl CodePolicy {
    /// 20 characters (100 bits), valid 24 hours, burned after 10 wrong attempts.
    pub const OWNER_SETUP: Self = Self {
        format: CodeFormat {
            groups: 5,
            group_len: 4,
        },
        ttl: Duration::from_hours(24),
        max_attempts: 10,
    };

    /// 12 characters (60 bits), valid 10 minutes, burned after 5 wrong attempts.
    pub const PAIRING: Self = Self {
        format: CodeFormat {
            groups: 3,
            group_len: 4,
        },
        ttl: Duration::from_mins(10),
        max_attempts: 5,
    };
}

/// Generates a code in display form (`XXXX-XXXX-...`).
pub fn generate_code(format: CodeFormat) -> Result<SecretString, RandomError> {
    let mut raw = zeroize::Zeroizing::new(vec![0u8; format.chars()]);
    fill_random(&mut raw)?;
    let mut out = String::with_capacity(format.display_len());
    for (i, b) in raw.iter().enumerate() {
        if i > 0 && format.group_len > 0 && i % format.group_len == 0 {
            out.push('-');
        }
        out.push(char::from(CODE_ALPHABET[usize::from(b & 31)]));
    }
    Ok(SecretString::new(out))
}

/// Canonical form of user input (upper case, no separators, look-alikes
/// mapped), or `None` when it contains anything outside the alphabet.
/// Input longer than 256 bytes is refused without inspection.
pub fn normalize_code(input: &str) -> Option<SecretString> {
    if input.len() > 256 {
        return None;
    }
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        let c = match c.to_ascii_uppercase() {
            '-' | ' ' | '\t' => continue,
            'O' => '0',
            'I' | 'L' => '1',
            c if u8::try_from(c).is_ok_and(|b| CODE_ALPHABET.contains(&b)) => c,
            _ => return None,
        };
        out.push(c);
    }
    if out.is_empty() {
        None
    } else {
        Some(SecretString::new(out))
    }
}

/// At-rest hash of a canonical code (see module docs).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct CodeHash(TokenHash);

impl CodeHash {
    /// Hash of a one-time code (`label = "offtray-code-v1"`).
    pub fn of_code(canonical: &str) -> Self {
        Self::labelled("offtray-code-v1", canonical)
    }

    pub(crate) fn labelled(label: &str, canonical: &str) -> Self {
        Self(TokenHash::from_bytes(sha384_labelled(
            label,
            &[canonical.as_bytes()],
        )))
    }

    pub fn from_slice(bytes: &[u8]) -> Option<Self> {
        TokenHash::from_slice(bytes).map(Self)
    }

    pub const fn as_bytes(&self) -> &[u8; 48] {
        self.0.as_bytes()
    }

    pub fn ct_eq(&self, other: &Self) -> bool {
        self.0.ct_eq(&other.0)
    }
}

impl fmt::Debug for CodeHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("CodeHash(..)")
    }
}

/// What a [`CodeStore`] persists. Never the code itself.
#[derive(Debug, Clone)]
pub struct CodeRecord {
    /// Random opaque id.
    pub id: String,
    pub purpose: CodePurpose,
    pub hash: CodeHash,
    pub created_at: Instant,
    pub expires_at: Instant,
    /// Wrong attempts counted against this code so far.
    pub attempts: u32,
    pub max_attempts: u32,
    /// The session that minted a pairing code.
    pub created_by: Option<SessionId>,
}

/// Result of [`CodeStore::record_failure`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FailureOutcome {
    /// Unused, unexpired codes of the purpose that were charged.
    pub charged: u64,
    /// Codes among them that reached `max_attempts` and were burned.
    pub burned: u64,
}

/// Persistence port for one-time codes (the storage crate's
/// `one_time_codes` table).
#[async_trait]
pub trait CodeStore: Send + Sync + fmt::Debug {
    /// Inserts a code; [`StoreError::Conflict`] on a duplicate id or hash.
    async fn insert(&self, record: CodeRecord) -> Result<(), StoreError>;
    /// Atomically consumes (deletes or marks used) and returns the unused
    /// code with this hash, if its purpose is one of `purposes`. Expired
    /// codes are consumed and returned too; the caller reports them expired.
    async fn take(
        &self,
        hash: &CodeHash,
        purposes: &[CodePurpose],
    ) -> Result<Option<CodeRecord>, StoreError>;
    /// Adds one wrong attempt to every unused code of `purpose` that has not
    /// expired at `now`, and burns (deletes) those reaching `max_attempts`.
    async fn record_failure(
        &self,
        purpose: CodePurpose,
        now: Instant,
    ) -> Result<FailureOutcome, StoreError>;
    /// Deletes every code of `purpose`; returns how many.
    async fn delete_purpose(&self, purpose: CodePurpose) -> Result<u64, StoreError>;
    /// Deletes codes with `expires_at <= now`; returns how many.
    async fn delete_expired(&self, now: Instant) -> Result<u64, StoreError>;
}

/// In-memory [`CodeStore`].
#[derive(Debug, Default)]
pub struct MemoryCodeStore {
    codes: Mutex<HashMap<String, CodeRecord>>,
}

impl MemoryCodeStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, HashMap<String, CodeRecord>>, StoreError> {
        self.codes.lock().map_err(|_| StoreError::poisoned())
    }

    /// Number of stored codes (tests).
    pub fn len(&self) -> usize {
        self.codes.lock().map_or(0, |c| c.len())
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn count(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

#[async_trait]
impl CodeStore for MemoryCodeStore {
    async fn insert(&self, record: CodeRecord) -> Result<(), StoreError> {
        let mut codes = self.lock()?;
        if codes.contains_key(&record.id) || codes.values().any(|c| c.hash == record.hash) {
            return Err(StoreError::Conflict);
        }
        codes.insert(record.id.clone(), record);
        Ok(())
    }

    async fn take(
        &self,
        hash: &CodeHash,
        purposes: &[CodePurpose],
    ) -> Result<Option<CodeRecord>, StoreError> {
        let mut codes = self.lock()?;
        let id = codes
            .values()
            .find(|c| c.hash == *hash && purposes.contains(&c.purpose))
            .map(|c| c.id.clone());
        Ok(id.and_then(|id| codes.remove(&id)))
    }

    async fn record_failure(
        &self,
        purpose: CodePurpose,
        now: Instant,
    ) -> Result<FailureOutcome, StoreError> {
        let mut codes = self.lock()?;
        let mut outcome = FailureOutcome::default();
        for c in codes.values_mut() {
            if c.purpose == purpose && c.expires_at > now {
                c.attempts = c.attempts.saturating_add(1);
                outcome.charged += 1;
            }
        }
        let before = codes.len();
        codes.retain(|_, c| !(c.purpose == purpose && c.attempts >= c.max_attempts));
        outcome.burned = count(before - codes.len());
        Ok(outcome)
    }

    async fn delete_purpose(&self, purpose: CodePurpose) -> Result<u64, StoreError> {
        let mut codes = self.lock()?;
        let before = codes.len();
        codes.retain(|_, c| c.purpose != purpose);
        Ok(count(before - codes.len()))
    }

    async fn delete_expired(&self, now: Instant) -> Result<u64, StoreError> {
        let mut codes = self.lock()?;
        let before = codes.len();
        codes.retain(|_, c| c.expires_at > now);
        Ok(count(before - codes.len()))
    }
}

/// A freshly minted code. `code` is shown once (console or UI) and never stored.
#[derive(Debug, Clone)]
pub struct IssuedCode {
    pub code: SecretString,
    pub record: CodeRecord,
}

impl IssuedCode {
    /// The contract response of `POST /auth/pairing-codes`.
    pub fn to_pairing_code(&self) -> PairingCode {
        PairingCode {
            code: self.code.expose().to_owned(),
            expires_at: self.record.expires_at,
        }
    }
}

/// Why a code was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CodeRejection {
    /// Not in the code alphabet or of no accepted length.
    Malformed,
    /// No active code matches.
    Invalid,
    /// The code matched but had expired (it is now consumed).
    Expired,
    /// This attempt burned the active code(s) of the purpose.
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

#[derive(Debug, Clone)]
pub enum CodeRedemption {
    Redeemed(CodeRecord),
    Rejected(CodeRejection),
}

#[derive(Debug, thiserror::Error)]
pub enum CodeError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Random(#[from] RandomError),
}

/// Mints and redeems one-time codes.
pub struct CodeManager {
    store: Arc<dyn CodeStore>,
    clock: Arc<dyn Clock>,
    owner_setup: CodePolicy,
    pairing: CodePolicy,
}

impl fmt::Debug for CodeManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CodeManager")
            .field("owner_setup", &self.owner_setup)
            .field("pairing", &self.pairing)
            .finish_non_exhaustive()
    }
}

impl CodeManager {
    /// With the default policies ([`CodePolicy::OWNER_SETUP`], [`CodePolicy::PAIRING`]).
    pub fn new(store: Arc<dyn CodeStore>, clock: Arc<dyn Clock>) -> Self {
        Self::with_policies(store, clock, CodePolicy::OWNER_SETUP, CodePolicy::PAIRING)
    }

    pub fn with_policies(
        store: Arc<dyn CodeStore>,
        clock: Arc<dyn Clock>,
        owner_setup: CodePolicy,
        pairing: CodePolicy,
    ) -> Self {
        Self {
            store,
            clock,
            owner_setup,
            pairing,
        }
    }

    pub const fn policy(&self, purpose: CodePurpose) -> &CodePolicy {
        match purpose {
            CodePurpose::OwnerSetup => &self.owner_setup,
            CodePurpose::Pairing => &self.pairing,
        }
    }

    /// Mints the console setup code. Call at startup while no owner exists;
    /// any previous setup code is invalidated. The server binary prints the
    /// code to its own console, never to a network client.
    pub async fn mint_owner_setup(&self) -> Result<IssuedCode, CodeError> {
        self.mint(CodePurpose::OwnerSetup, None).await
    }

    /// Mints a pairing code for a signed-in session. Any previous pairing
    /// code is invalidated (one active pairing code at a time).
    pub async fn mint_pairing(&self, created_by: &SessionId) -> Result<IssuedCode, CodeError> {
        self.mint(CodePurpose::Pairing, Some(created_by.clone()))
            .await
    }

    async fn mint(
        &self,
        purpose: CodePurpose,
        created_by: Option<SessionId>,
    ) -> Result<IssuedCode, CodeError> {
        let policy = *self.policy(purpose);
        let now = self.clock.now();
        self.store.delete_expired(now).await?;
        self.store.delete_purpose(purpose).await?;
        let code = generate_code(policy.format)?;
        let canonical = normalize_code(code.expose()).ok_or(RandomError)?;
        let record = CodeRecord {
            id: random_id()?,
            purpose,
            hash: CodeHash::of_code(canonical.expose()),
            created_at: now,
            expires_at: clock::add(now, policy.ttl),
            attempts: 0,
            max_attempts: policy.max_attempts.max(1),
            created_by,
        };
        self.store.insert(record.clone()).await?;
        Ok(IssuedCode { code, record })
    }

    /// Redeems `input` for one of `accept` (the server accepts
    /// `[OwnerSetup]` while no owner exists and `[Pairing]` afterwards).
    /// Every refusal except `Expired` counts as a wrong attempt against the
    /// active codes of the accepted purposes.
    pub async fn redeem(
        &self,
        input: &str,
        accept: &[CodePurpose],
    ) -> Result<CodeRedemption, CodeError> {
        let now = self.clock.now();
        let canonical = normalize_code(input).filter(|c| {
            accept
                .iter()
                .any(|p| self.policy(*p).format.chars() == c.len())
        });
        let Some(canonical) = canonical else {
            return self.fail(accept, now, CodeRejection::Malformed).await;
        };
        let hash = CodeHash::of_code(canonical.expose());
        match self.store.take(&hash, accept).await? {
            Some(record) if record.hash.ct_eq(&hash) && accept.contains(&record.purpose) => {
                if now >= record.expires_at {
                    Ok(CodeRedemption::Rejected(CodeRejection::Expired))
                } else {
                    Ok(CodeRedemption::Redeemed(record))
                }
            }
            _ => self.fail(accept, now, CodeRejection::Invalid).await,
        }
    }

    async fn fail(
        &self,
        accept: &[CodePurpose],
        now: Instant,
        rejection: CodeRejection,
    ) -> Result<CodeRedemption, CodeError> {
        let mut burned = 0;
        for purpose in accept {
            burned += self.store.record_failure(*purpose, now).await?.burned;
        }
        Ok(CodeRedemption::Rejected(if burned > 0 {
            CodeRejection::LockedOut
        } else {
            rejection
        }))
    }

    /// Deletes expired codes; returns how many.
    pub async fn prune_expired(&self) -> Result<u64, CodeError> {
        Ok(self.store.delete_expired(self.clock.now()).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alphabet_has_32_unambiguous_symbols() {
        let mut seen = std::collections::HashSet::new();
        for c in CODE_ALPHABET {
            assert!(seen.insert(*c));
            assert!(!b"ILOU".contains(c));
        }
        assert_eq!(seen.len(), 32);
        assert_eq!(CodePolicy::PAIRING.format.entropy_bits(), 60);
        assert_eq!(CodePolicy::OWNER_SETUP.format.entropy_bits(), 100);
    }
}
