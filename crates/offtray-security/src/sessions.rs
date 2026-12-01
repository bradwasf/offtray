//! Opaque bearer-token sessions with per-session CSRF tokens.
//!
//! - Tokens are 256-bit random values (base64url, 43 characters). The store
//!   only ever sees [`hash_token`] of a token (SHA-384).
//! - [`SessionManager::validate`] enforces the absolute expiry and the idle
//!   timeout and deletes such sessions on sight. Last-seen is written at most
//!   once per [`SessionConfig::touch_interval`], so a busy client does not
//!   cause a database write per request.
//! - CSRF tokens are derived, not stored:
//!   `HMAC-SHA-512(csrf_secret, "offtray-csrf-v1", session id)` with a
//!   random 256-bit secret per session, verified in constant time.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::api::{DeviceKind, DeviceSession};
use offtray_contracts::{Instant, SessionId};

use crate::clock::{self, Clock};
use crate::error::StoreError;
use crate::secret::{Key32, SecretString};
use crate::tokens::{
    RandomError, TOKEN_CHARS, TokenHash, b64url, constant_time_eq, hash_token, hmac_sha512,
    is_well_formed_token, random_id, random_token,
};

const CSRF_LABEL: &[u8] = b"offtray-csrf-v1";
/// Characters of a CSRF token (HMAC-SHA-512, base64url).
pub const CSRF_TOKEN_CHARS: usize = 86;
/// Longest device name kept (characters).
pub const MAX_DEVICE_NAME_CHARS: usize = 64;

/// Session lifetimes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SessionConfig {
    /// Absolute lifetime from sign-in. Rotation does not extend it.
    pub absolute_ttl: Duration,
    /// A session unused for this long is dead.
    pub idle_timeout: Duration,
    /// Minimum interval between two last-seen writes for one session.
    pub touch_interval: Duration,
}

impl Default for SessionConfig {
    /// 30 days absolute, 7 days idle, last-seen written at most once a minute.
    fn default() -> Self {
        Self {
            absolute_ttl: Duration::from_hours(30 * 24),
            idle_timeout: Duration::from_hours(7 * 24),
            touch_interval: Duration::from_mins(1),
        }
    }
}

/// What a [`SessionStore`] persists. Never the token itself.
#[derive(Debug, Clone)]
pub struct SessionRecord {
    pub id: SessionId,
    /// SHA-384 of the bearer token (unique).
    pub token_hash: TokenHash,
    /// Per-session key for the CSRF token (32 random bytes).
    pub csrf_secret: Key32,
    pub kind: DeviceKind,
    pub device_name: String,
    pub created_at: Instant,
    /// When the owner last proved who they are for this session (signed in
    /// with a setup code, recovery code, passkey or the desktop bootstrap).
    /// A session signed in with a pairing code inherits the time of the
    /// session that minted the code, so a pairing code never makes a stale
    /// session fresh again. Rotation keeps it. Drives the re-authentication
    /// rule for sensitive changes.
    pub authenticated_at: Instant,
    pub last_seen_at: Instant,
    pub expires_at: Instant,
}

/// Persistence port for sessions. The storage crate's `sessions` table
/// implements it in the server; [`MemorySessionStore`] is for tests and
/// demo mode. Implementations must enforce uniqueness of `id` and
/// `token_hash` (returning [`StoreError::Conflict`]).
#[async_trait]
pub trait SessionStore: Send + Sync + fmt::Debug {
    async fn insert(&self, record: SessionRecord) -> Result<(), StoreError>;
    async fn find_by_token_hash(
        &self,
        token_hash: &TokenHash,
    ) -> Result<Option<SessionRecord>, StoreError>;
    async fn find_by_id(&self, id: &SessionId) -> Result<Option<SessionRecord>, StoreError>;
    /// Sets `last_seen_at`. A missing session is not an error.
    async fn touch(&self, id: &SessionId, last_seen_at: Instant) -> Result<(), StoreError>;
    /// Atomically deletes `old` and inserts `new` (one transaction). Returns
    /// `false`, changing nothing, when `old` no longer exists (it was revoked
    /// or rotated concurrently).
    async fn replace(&self, old: &SessionId, new: SessionRecord) -> Result<bool, StoreError>;
    /// Returns true when a session was deleted.
    async fn delete(&self, id: &SessionId) -> Result<bool, StoreError>;
    /// Deletes every session except `keep` (if given); returns how many.
    async fn delete_all_except(&self, keep: Option<&SessionId>) -> Result<u64, StoreError>;
    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError>;
    /// Deletes sessions with `expires_at <= now`; returns how many.
    async fn delete_expired(&self, now: Instant) -> Result<u64, StoreError>;
}

/// In-memory [`SessionStore`].
#[derive(Debug, Default)]
pub struct MemorySessionStore {
    by_id: Mutex<HashMap<SessionId, SessionRecord>>,
}

impl MemorySessionStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, HashMap<SessionId, SessionRecord>>, StoreError> {
        self.by_id.lock().map_err(|_| StoreError::poisoned())
    }
}

fn insert_unique(
    map: &mut HashMap<SessionId, SessionRecord>,
    record: SessionRecord,
) -> Result<(), StoreError> {
    if map.contains_key(&record.id) || map.values().any(|r| r.token_hash == record.token_hash) {
        return Err(StoreError::Conflict);
    }
    map.insert(record.id.clone(), record);
    Ok(())
}

#[async_trait]
impl SessionStore for MemorySessionStore {
    async fn insert(&self, record: SessionRecord) -> Result<(), StoreError> {
        insert_unique(&mut *self.lock()?, record)
    }

    async fn find_by_token_hash(
        &self,
        token_hash: &TokenHash,
    ) -> Result<Option<SessionRecord>, StoreError> {
        Ok(self
            .lock()?
            .values()
            .find(|r| r.token_hash == *token_hash)
            .cloned())
    }

    async fn find_by_id(&self, id: &SessionId) -> Result<Option<SessionRecord>, StoreError> {
        Ok(self.lock()?.get(id).cloned())
    }

    async fn touch(&self, id: &SessionId, last_seen_at: Instant) -> Result<(), StoreError> {
        if let Some(r) = self.lock()?.get_mut(id) {
            r.last_seen_at = last_seen_at;
        }
        Ok(())
    }

    async fn replace(&self, old: &SessionId, new: SessionRecord) -> Result<bool, StoreError> {
        let mut map = self.lock()?;
        let Some(previous) = map.remove(old) else {
            return Ok(false);
        };
        if let Err(e) = insert_unique(&mut map, new) {
            map.insert(previous.id.clone(), previous);
            return Err(e);
        }
        Ok(true)
    }

    async fn delete(&self, id: &SessionId) -> Result<bool, StoreError> {
        Ok(self.lock()?.remove(id).is_some())
    }

    async fn delete_all_except(&self, keep: Option<&SessionId>) -> Result<u64, StoreError> {
        let mut map = self.lock()?;
        let before = map.len();
        map.retain(|id, _| Some(id) == keep);
        Ok(u64::try_from(before - map.len()).unwrap_or(u64::MAX))
    }

    async fn list(&self) -> Result<Vec<SessionRecord>, StoreError> {
        Ok(self.lock()?.values().cloned().collect())
    }

    async fn delete_expired(&self, now: Instant) -> Result<u64, StoreError> {
        let mut map = self.lock()?;
        let before = map.len();
        map.retain(|_, r| r.expires_at > now);
        Ok(u64::try_from(before - map.len()).unwrap_or(u64::MAX))
    }
}

/// Why a presented token was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SessionRejection {
    /// Not a plausible token (wrong length or characters). Never looked up.
    Malformed,
    /// No session has this token (never existed, revoked or rotated).
    Unknown,
    /// Past the absolute expiry. The session was deleted.
    Expired,
    /// Unused for longer than the idle timeout. The session was deleted.
    Idle,
}

impl SessionRejection {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Malformed => "malformed",
            Self::Unknown => "unknown",
            Self::Expired => "expired",
            Self::Idle => "idle",
        }
    }
}

/// Outcome of [`SessionManager::validate`].
#[derive(Debug, Clone)]
pub enum SessionValidation {
    Valid(SessionRecord),
    Rejected(SessionRejection),
}

impl SessionValidation {
    pub fn is_valid(&self) -> bool {
        matches!(self, Self::Valid(_))
    }

    pub fn session(self) -> Option<SessionRecord> {
        match self {
            Self::Valid(s) => Some(s),
            Self::Rejected(_) => None,
        }
    }

    pub fn rejection(&self) -> Option<SessionRejection> {
        match self {
            Self::Valid(_) => None,
            Self::Rejected(r) => Some(*r),
        }
    }
}

/// A new session. `token` goes into the cookie and is never stored.
#[derive(Debug, Clone)]
pub struct CreatedSession {
    pub token: SecretString,
    pub record: SessionRecord,
    pub csrf_token: SecretString,
}

#[derive(Debug, thiserror::Error)]
pub enum SessionError {
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Random(#[from] RandomError),
    #[error("device name must contain 1-64 visible characters")]
    InvalidDeviceName,
    #[error("session configuration is invalid: {0}")]
    InvalidConfig(&'static str),
}

/// Creates, validates, rotates and revokes sessions.
pub struct SessionManager {
    store: Arc<dyn SessionStore>,
    config: SessionConfig,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for SessionManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionManager")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SessionManager {
    pub fn new(
        store: Arc<dyn SessionStore>,
        config: SessionConfig,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, SessionError> {
        if config.absolute_ttl.is_zero() || config.idle_timeout.is_zero() {
            return Err(SessionError::InvalidConfig(
                "absolute and idle lifetimes must be positive",
            ));
        }
        if config.touch_interval >= config.idle_timeout {
            return Err(SessionError::InvalidConfig(
                "touch interval must be shorter than the idle timeout",
            ));
        }
        Ok(Self {
            store,
            config,
            clock,
        })
    }

    pub const fn config(&self) -> &SessionConfig {
        &self.config
    }

    /// Signs a device in. `device_name` is trimmed and must keep 1-64
    /// characters, none of them control characters.
    pub async fn create(
        &self,
        kind: DeviceKind,
        device_name: &str,
    ) -> Result<CreatedSession, SessionError> {
        self.create_authenticated_at(kind, device_name, None).await
    }

    /// Like [`Self::create`], with the sign-in time the session inherits
    /// (`None`: now). A time in the future is clamped to now.
    pub async fn create_authenticated_at(
        &self,
        kind: DeviceKind,
        device_name: &str,
        authenticated_at: Option<Instant>,
    ) -> Result<CreatedSession, SessionError> {
        let name = clean_device_name(device_name).ok_or(SessionError::InvalidDeviceName)?;
        let now = self.clock.now();
        let (token, mut record) =
            new_record(kind, name, now, clock::add(now, self.config.absolute_ttl))?;
        if let Some(at) = authenticated_at {
            record.authenticated_at = at.min(now);
        }
        self.store.insert(record.clone()).await?;
        let csrf_token = csrf_token(&record);
        Ok(CreatedSession {
            token,
            record,
            csrf_token,
        })
    }

    /// Validates a presented bearer token.
    pub async fn validate(&self, token: &str) -> Result<SessionValidation, SessionError> {
        if !is_well_formed_token(token, 16, 128) {
            return Ok(SessionValidation::Rejected(SessionRejection::Malformed));
        }
        let Some(mut session) = self.store.find_by_token_hash(&hash_token(token)).await? else {
            return Ok(SessionValidation::Rejected(SessionRejection::Unknown));
        };
        let now = self.clock.now();
        if now >= session.expires_at {
            self.store.delete(&session.id).await?;
            return Ok(SessionValidation::Rejected(SessionRejection::Expired));
        }
        let idle_for = clock::elapsed(session.last_seen_at, now);
        if idle_for >= self.config.idle_timeout {
            self.store.delete(&session.id).await?;
            return Ok(SessionValidation::Rejected(SessionRejection::Idle));
        }
        if idle_for >= self.config.touch_interval {
            self.store.touch(&session.id, now).await?;
            session.last_seen_at = now;
        }
        Ok(SessionValidation::Valid(session))
    }

    /// Issues a fresh token and id for a valid session and invalidates the
    /// old ones atomically (session-fixation defence; call on every privilege
    /// change, e.g. after registering a passkey). The CSRF token changes too.
    /// The absolute expiry and `created_at` are kept, so rotation never
    /// extends a session's life. `None` when `token` is not valid.
    pub async fn rotate(&self, token: &str) -> Result<Option<CreatedSession>, SessionError> {
        let SessionValidation::Valid(old) = self.validate(token).await? else {
            return Ok(None);
        };
        let now = self.clock.now();
        let (token, mut record) =
            new_record(old.kind, old.device_name.clone(), now, old.expires_at)?;
        record.created_at = old.created_at;
        record.authenticated_at = old.authenticated_at;
        if !self.store.replace(&old.id, record.clone()).await? {
            return Ok(None);
        }
        let csrf_token = csrf_token(&record);
        Ok(Some(CreatedSession {
            token,
            record,
            csrf_token,
        }))
    }

    /// Signs one device out. True when it existed.
    pub async fn revoke(&self, id: &SessionId) -> Result<bool, SessionError> {
        Ok(self.store.delete(id).await?)
    }

    /// Signs every other device out; returns how many.
    pub async fn revoke_all_others(&self, keep: &SessionId) -> Result<u64, SessionError> {
        Ok(self.store.delete_all_except(Some(keep)).await?)
    }

    /// Signs every device out; returns how many.
    pub async fn revoke_all(&self) -> Result<u64, SessionError> {
        Ok(self.store.delete_all_except(None).await?)
    }

    /// Live sessions, oldest first (expired ones are pruned, idle ones hidden).
    pub async fn list(&self) -> Result<Vec<SessionRecord>, SessionError> {
        let now = self.clock.now();
        self.store.delete_expired(now).await?;
        let mut live: Vec<SessionRecord> = self
            .store
            .list()
            .await?
            .into_iter()
            .filter(|s| {
                now < s.expires_at && clock::elapsed(s.last_seen_at, now) < self.config.idle_timeout
            })
            .collect();
        live.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(live)
    }

    /// [`Self::list`] as the contract's `DeviceSession`s, marking `current`.
    pub async fn list_devices(
        &self,
        current: Option<&SessionId>,
    ) -> Result<Vec<DeviceSession>, SessionError> {
        Ok(self
            .list()
            .await?
            .iter()
            .map(|s| self.device_session(s, current))
            .collect())
    }

    /// The contract view of one session.
    pub fn device_session(
        &self,
        record: &SessionRecord,
        current: Option<&SessionId>,
    ) -> DeviceSession {
        DeviceSession {
            id: record.id.clone(),
            device_name: record.device_name.clone(),
            kind: record.kind,
            created_at: record.created_at,
            last_seen_at: record.last_seen_at,
            expires_at: self.effective_expiry(record),
            current: current == Some(&record.id),
        }
    }

    /// When the session dies if it stays unused: the earlier of the absolute
    /// expiry and last-seen plus the idle timeout.
    pub fn effective_expiry(&self, record: &SessionRecord) -> Instant {
        record
            .expires_at
            .min(clock::add(record.last_seen_at, self.config.idle_timeout))
    }

    /// Deletes sessions past their absolute expiry; returns how many.
    pub async fn prune_expired(&self) -> Result<u64, SessionError> {
        Ok(self.store.delete_expired(self.clock.now()).await?)
    }

    /// Whether the owner signed in for this session within `window` (the
    /// re-authentication rule for sensitive changes).
    pub fn authenticated_within(&self, record: &SessionRecord, window: Duration) -> bool {
        clock::elapsed(record.authenticated_at, self.clock.now()) <= window
    }

    /// The CSRF token of a session (for `SessionInfo.csrfToken`).
    pub fn csrf_token_for(&self, record: &SessionRecord) -> SecretString {
        csrf_token(record)
    }

    /// Constant-time check of the `X-CSRF-Token` header against the session.
    pub fn verify_csrf(&self, record: &SessionRecord, presented: Option<&str>) -> bool {
        verify_csrf(record, presented)
    }
}

fn new_record(
    kind: DeviceKind,
    device_name: String,
    now: Instant,
    expires_at: Instant,
) -> Result<(SecretString, SessionRecord), SessionError> {
    let token = random_token()?;
    let id = SessionId::new(random_id()?).map_err(|_| SessionError::Random(RandomError))?;
    let record = SessionRecord {
        id,
        token_hash: hash_token(token.expose()),
        csrf_secret: Key32::generate()?,
        kind,
        device_name,
        created_at: now,
        authenticated_at: now,
        last_seen_at: now,
        expires_at,
    };
    debug_assert_eq!(token.len(), TOKEN_CHARS);
    Ok((token, record))
}

/// `HMAC-SHA-512(csrf_secret, "offtray-csrf-v1", session id)`, base64url.
pub fn csrf_token(record: &SessionRecord) -> SecretString {
    let mac = hmac_sha512(
        record.csrf_secret.expose(),
        &[CSRF_LABEL, record.id.as_str().as_bytes()],
    );
    SecretString::new(b64url(&mac))
}

/// Constant-time CSRF verification. Missing, empty or overlong values fail.
pub fn verify_csrf(record: &SessionRecord, presented: Option<&str>) -> bool {
    let Some(presented) = presented else {
        return false;
    };
    if presented.is_empty() || presented.len() > 256 {
        return false;
    }
    let expected = csrf_token(record);
    constant_time_eq(expected.expose().as_bytes(), presented.as_bytes())
}

/// Trims, rejects control characters and empty names, keeps at most 64 characters.
fn clean_device_name(name: &str) -> Option<String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    Some(trimmed.chars().take(MAX_DEVICE_NAME_CHARS).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn device_names_are_cleaned() {
        assert_eq!(clean_device_name("  Mac  ").as_deref(), Some("Mac"));
        assert_eq!(clean_device_name(""), None);
        assert_eq!(clean_device_name("   "), None);
        assert_eq!(clean_device_name("a\nb"), None);
        assert_eq!(
            clean_device_name(&"x".repeat(100)).map(|s| s.chars().count()),
            Some(64)
        );
    }
}
