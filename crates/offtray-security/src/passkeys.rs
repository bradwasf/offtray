//! Passkeys: a WebAuthn relying party for the single owner.
//!
//! Verification of attestation and assertion responses is delegated to the
//! `passkey-auth` crate (pure Rust, no OpenSSL; see the README for the
//! library decision). This module adds the policy around it:
//!
//! - Passkeys are offered only when the owner configured an HTTPS origin and
//!   a relying-party ID ([`ValidatedHostConfig::passkeys_available`]).
//! - The `origin` in `clientDataJSON` must equal one of the registered
//!   origins exactly; the RP ID hash must match the configured RP ID; user
//!   verification is **required** in both ceremonies; cross-origin iframes
//!   are refused.
//! - Challenges are 256-bit random values held in an in-memory
//!   [`ChallengeStore`]: bounded, expiring (default 2 minutes) and single
//!   use (a challenge is removed when verification is attempted, whether it
//!   succeeds or not). A registration challenge is bound to the session that
//!   requested it.
//! - Sign-in is usernameless (discoverable credentials, empty
//!   `allowCredentials`); the assertion's `userHandle` must equal the one
//!   stored with the credential.
//! - Credential IDs are unique; the signature counter must increase when
//!   either side is non-zero (a regression is refused as a possible cloned
//!   authenticator); the backup-eligible flag must not change.
//! - Changing the RP ID invalidates passkeys registered under the old one
//!   ([`PasskeyManager::count_invalidated_by`]).
//!
//! Options and credentials use the browser's standard JSON forms
//! (`PublicKeyCredential.parseCreationOptionsFromJSON` /
//! `parseRequestOptionsFromJSON` input, and `PublicKeyCredential.toJSON()`
//! output), carried opaquely by the contract.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use offtray_contracts::api::{
    Passkey, PasskeyChallenge, PasskeyLoginVerify, PasskeyRegisterVerify,
};
use offtray_contracts::{Instant, SessionId};
use passkey_auth::{
    Attachment, AuthenticationResponse, AuthenticationState, CosePublicKey, CredentialId,
    PasskeyCredential, RegistrationResponse, RegistrationState, Webauthn,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::clock::{self, Clock};
use crate::error::StoreError;
use crate::host_config::ValidatedHostConfig;
use crate::tokens::{RandomError, b64url, b64url_decode, constant_time_eq, random_id};

/// The library refuses ceremonies older than 300 s (by the system clock);
/// longer TTLs are clamped to it.
const LIBRARY_MAX_AGE: Duration = Duration::from_secs(300);
const MAX_CREDENTIAL_ID_BYTES: usize = 1023;
const MAX_FIELD_CHARS: usize = 64 * 1024;

/// Relying-party settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyConfig {
    /// Shown by the authenticator (`rp.name`).
    pub rp_name: String,
    /// `user.name` / `user.displayName` of the single owner.
    pub user_name: String,
    pub user_display_name: String,
    /// The owner's WebAuthn user handle (1-64 opaque bytes, not personal
    /// data). Derive it once, e.g. `KeyMaterial::derive("webauthn-user-handle")`.
    pub user_handle: Vec<u8>,
    /// How long a challenge stays valid (at most 300 s).
    pub challenge_ttl: Duration,
    /// Most ceremonies pending at once; the oldest is evicted beyond it.
    pub max_pending: usize,
}

impl PasskeyConfig {
    pub fn new(user_handle: Vec<u8>) -> Self {
        Self {
            rp_name: "Offtray".to_owned(),
            user_name: "owner".to_owned(),
            user_display_name: "Offtray owner".to_owned(),
            user_handle,
            challenge_ttl: Duration::from_secs(120),
            max_pending: 64,
        }
    }
}

/* ------------------------------------------------------------- records */

/// Everything needed to verify future assertions, serialized into the
/// storage crate's `passkeys.credential` blob by [`Self::to_bytes`].
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StoredCredential {
    /// Format version (1).
    pub v: u32,
    pub rp_id: String,
    /// base64url.
    pub user_handle: String,
    /// The `COSE_Key` as the authenticator sent it, base64url.
    pub public_key_cose: String,
    pub counter: u32,
    pub transports: Vec<String>,
    /// AAGUID, base64url (informational).
    pub aaguid: String,
    pub backup_eligible: Option<bool>,
    pub backup_state: Option<bool>,
}

impl fmt::Debug for StoredCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredCredential")
            .field("rp_id", &self.rp_id)
            .field("counter", &self.counter)
            .finish_non_exhaustive()
    }
}

impl StoredCredential {
    pub fn to_bytes(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice::<Self>(bytes)
            .ok()
            .filter(|c| c.v == 1)
    }
}

/// A registered passkey.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PasskeyRecord {
    /// Opaque random id (the contract's `Passkey.id`).
    pub id: String,
    /// The authenticator's credential id (unique).
    pub credential_id: Vec<u8>,
    pub name: String,
    pub created_at: Instant,
    pub last_used_at: Option<Instant>,
    pub credential: StoredCredential,
}

impl PasskeyRecord {
    pub fn to_contract(&self) -> Passkey {
        Passkey {
            id: self.id.clone(),
            name: self.name.clone(),
            created_at: self.created_at,
            last_used_at: self.last_used_at,
        }
    }
}

/// What a successful assertion changes on the stored credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CredentialUse {
    pub counter: u32,
    pub backup_eligible: bool,
    pub backup_state: bool,
    pub used_at: Instant,
}

/// Persistence port for passkeys (the storage crate's `passkeys` table).
#[async_trait]
pub trait PasskeyStore: Send + Sync + fmt::Debug {
    /// [`StoreError::Conflict`] on a duplicate `id` or `credential_id`.
    async fn insert(&self, record: PasskeyRecord) -> Result<(), StoreError>;
    async fn find_by_credential_id(
        &self,
        credential_id: &[u8],
    ) -> Result<Option<PasskeyRecord>, StoreError>;
    async fn list(&self) -> Result<Vec<PasskeyRecord>, StoreError>;
    /// True when a passkey was deleted.
    async fn delete(&self, id: &str) -> Result<bool, StoreError>;
    /// Atomically applies `update` if the stored counter still equals
    /// `expected_counter` (compare-and-set against concurrent assertions).
    /// False when it did not (the passkey changed or disappeared).
    async fn record_use(
        &self,
        id: &str,
        expected_counter: u32,
        update: CredentialUse,
    ) -> Result<bool, StoreError>;
}

/// In-memory [`PasskeyStore`].
#[derive(Debug, Default)]
pub struct MemoryPasskeyStore {
    records: Mutex<Vec<PasskeyRecord>>,
}

impl MemoryPasskeyStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Vec<PasskeyRecord>>, StoreError> {
        self.records.lock().map_err(|_| StoreError::poisoned())
    }
}

#[async_trait]
impl PasskeyStore for MemoryPasskeyStore {
    async fn insert(&self, record: PasskeyRecord) -> Result<(), StoreError> {
        let mut records = self.lock()?;
        if records
            .iter()
            .any(|r| r.id == record.id || r.credential_id == record.credential_id)
        {
            return Err(StoreError::Conflict);
        }
        records.push(record);
        Ok(())
    }

    async fn find_by_credential_id(
        &self,
        credential_id: &[u8],
    ) -> Result<Option<PasskeyRecord>, StoreError> {
        Ok(self
            .lock()?
            .iter()
            .find(|r| r.credential_id == credential_id)
            .cloned())
    }

    async fn list(&self) -> Result<Vec<PasskeyRecord>, StoreError> {
        Ok(self.lock()?.clone())
    }

    async fn delete(&self, id: &str) -> Result<bool, StoreError> {
        let mut records = self.lock()?;
        let before = records.len();
        records.retain(|r| r.id != id);
        Ok(records.len() < before)
    }

    async fn record_use(
        &self,
        id: &str,
        expected_counter: u32,
        update: CredentialUse,
    ) -> Result<bool, StoreError> {
        let mut records = self.lock()?;
        let Some(r) = records
            .iter_mut()
            .find(|r| r.id == id && r.credential.counter == expected_counter)
        else {
            return Ok(false);
        };
        r.credential.counter = update.counter;
        r.credential.backup_eligible = Some(update.backup_eligible);
        r.credential.backup_state = Some(update.backup_state);
        r.last_used_at = Some(update.used_at);
        Ok(true)
    }
}

/* ---------------------------------------------------------- challenges */

enum Ceremony {
    Registration {
        state: RegistrationState,
        session_id: SessionId,
    },
    Authentication {
        state: AuthenticationState,
    },
}

struct Pending {
    ceremony: Ceremony,
    rp_id: String,
    created_at: Instant,
    expires_at: Instant,
}

/// Bounded, expiring, single-use store of ceremonies in progress.
pub struct ChallengeStore {
    pending: Mutex<HashMap<String, Pending>>,
    max_pending: usize,
}

impl fmt::Debug for ChallengeStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChallengeStore")
            .field("pending", &self.len())
            .field("max_pending", &self.max_pending)
            .finish()
    }
}

impl ChallengeStore {
    fn new(max_pending: usize) -> Self {
        Self {
            pending: Mutex::new(HashMap::new()),
            max_pending: max_pending.max(1),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Pending>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Ceremonies pending now (including expired ones not yet evicted).
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn insert(&self, id: String, pending: Pending, now: Instant) {
        let mut map = self.lock();
        map.retain(|_, p| p.expires_at > now);
        while map.len() >= self.max_pending {
            let oldest = map
                .iter()
                .min_by_key(|(_, p)| p.created_at)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => map.remove(&k),
                None => break,
            };
        }
        map.insert(id, pending);
    }

    fn take(&self, id: &str) -> Option<Pending> {
        self.lock().remove(id)
    }
}

/* ------------------------------------------------------------- errors */

#[derive(Debug, thiserror::Error)]
pub enum PasskeyError {
    #[error("passkeys need a registered HTTPS origin and a relying-party ID")]
    NotAvailable,
    #[error("unknown, used or evicted challenge")]
    UnknownChallenge,
    #[error("challenge expired")]
    ChallengeExpired,
    #[error("challenge belongs to another ceremony or session")]
    WrongCeremony,
    #[error("the relying-party ID changed during the ceremony")]
    RelyingPartyChanged,
    #[error("clientDataJSON origin is not a registered origin")]
    OriginMismatch,
    #[error("malformed credential: {0}")]
    MalformedCredential(&'static str),
    #[error("unknown credential")]
    UnknownCredential,
    #[error("credential is already registered")]
    DuplicateCredential,
    #[error("user verification is required")]
    UserVerificationRequired,
    #[error("signature verification failed")]
    InvalidSignature,
    #[error("signature counter did not increase (possible cloned authenticator)")]
    CounterRegression,
    #[error("passkey was used concurrently")]
    ConcurrentUse,
    #[error("passkey name must contain 1-64 visible characters")]
    InvalidName,
    #[error("WebAuthn verification failed: {0}")]
    Verification(&'static str),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Random(#[from] RandomError),
}

impl PasskeyError {
    /// A short, log-safe reason.
    pub fn reason(&self) -> &'static str {
        match self {
            Self::NotAvailable => "not_available",
            Self::UnknownChallenge => "unknown_challenge",
            Self::ChallengeExpired => "challenge_expired",
            Self::WrongCeremony => "wrong_ceremony",
            Self::RelyingPartyChanged => "rp_changed",
            Self::OriginMismatch => "origin_mismatch",
            Self::MalformedCredential(_) => "malformed_credential",
            Self::UnknownCredential => "unknown_credential",
            Self::DuplicateCredential => "duplicate_credential",
            Self::UserVerificationRequired => "user_verification_required",
            Self::InvalidSignature => "invalid_signature",
            Self::CounterRegression => "counter_regression",
            Self::ConcurrentUse => "concurrent_use",
            Self::InvalidName => "invalid_name",
            Self::Verification(r) => r,
            Self::Store(_) => "store",
            Self::Random(_) => "random",
        }
    }

    /// True for failures caused by the client (map to 400/401); false for
    /// server-side failures (500).
    pub fn is_client_error(&self) -> bool {
        !matches!(self, Self::Store(_) | Self::Random(_))
    }
}

/// Library errors are mapped to fixed reasons; their messages (which may
/// echo client input) are dropped.
fn map_library_error(e: &passkey_auth::Error) -> PasskeyError {
    use passkey_auth::Error as E;
    match e {
        E::UserNotVerified => PasskeyError::UserVerificationRequired,
        E::BadSignature => PasskeyError::InvalidSignature,
        E::CounterReplay { .. } => PasskeyError::CounterRegression,
        E::OriginMismatch { .. } => PasskeyError::OriginMismatch,
        E::ChallengeMismatch => PasskeyError::Verification("challenge_mismatch"),
        E::RpIdHashMismatch => PasskeyError::Verification("rp_id_mismatch"),
        E::UserNotPresent => PasskeyError::Verification("user_not_present"),
        E::UserHandleMismatch => PasskeyError::Verification("user_handle_mismatch"),
        E::ClientDataType { .. } => PasskeyError::Verification("client_data_type"),
        E::ClientData(_) => PasskeyError::Verification("client_data"),
        E::UnsupportedAlg(_) => PasskeyError::Verification("unsupported_algorithm"),
        E::BackupEligibilityChanged { .. } => {
            PasskeyError::Verification("backup_eligibility_changed")
        }
        E::CeremonyExpired { .. } => PasskeyError::ChallengeExpired,
        _ => PasskeyError::Verification("invalid_response"),
    }
}

/* ------------------------------------------------------------- manager */

/// The relying party derived from the host configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RelyingParty {
    rp_id: String,
    origins: Vec<String>,
}

fn relying_party(host: &ValidatedHostConfig) -> Result<RelyingParty, PasskeyError> {
    match host.relying_party_id() {
        Some(rp_id) if host.passkeys_available() => Ok(RelyingParty {
            rp_id: rp_id.to_owned(),
            origins: host
                .origins()
                .iter()
                .map(|o| o.as_str().to_owned())
                .collect(),
        }),
        _ => Err(PasskeyError::NotAvailable),
    }
}

pub struct PasskeyManager {
    store: Arc<dyn PasskeyStore>,
    challenges: ChallengeStore,
    config: PasskeyConfig,
    clock: Arc<dyn Clock>,
}

impl fmt::Debug for PasskeyManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PasskeyManager")
            .field("challenges", &self.challenges)
            .finish_non_exhaustive()
    }
}

impl PasskeyManager {
    pub fn new(
        store: Arc<dyn PasskeyStore>,
        mut config: PasskeyConfig,
        clock: Arc<dyn Clock>,
    ) -> Self {
        config.challenge_ttl = config.challenge_ttl.min(LIBRARY_MAX_AGE);
        Self {
            store,
            challenges: ChallengeStore::new(config.max_pending),
            config,
            clock,
        }
    }

    /// The pending-ceremony store (diagnostics and tests).
    pub fn challenges(&self) -> &ChallengeStore {
        &self.challenges
    }

    fn webauthn(&self, rp: &RelyingParty, origin: &str) -> Webauthn {
        Webauthn::new(&rp.rp_id, &self.config.rp_name, origin)
            .require_user_verification(true)
            .require_user_handle(true)
            .strict_base64(true)
            .authenticator_attachment(Attachment::Any)
    }

    fn remember(&self, ceremony: Ceremony, rp_id: String) -> Result<String, PasskeyError> {
        let now = self.clock.now();
        let id = random_id()?;
        self.challenges.insert(
            id.clone(),
            Pending {
                ceremony,
                rp_id,
                created_at: now,
                expires_at: clock::add(now, self.config.challenge_ttl),
            },
            now,
        );
        Ok(id)
    }

    fn take_pending(&self, challenge_id: &str) -> Result<Pending, PasskeyError> {
        let pending = self
            .challenges
            .take(challenge_id)
            .ok_or(PasskeyError::UnknownChallenge)?;
        if self.clock.now() >= pending.expires_at {
            return Err(PasskeyError::ChallengeExpired);
        }
        Ok(pending)
    }

    fn timeout_ms(&self) -> Value {
        Value::from(u64::try_from(self.config.challenge_ttl.as_millis()).unwrap_or(120_000))
    }

    /// `POST /auth/passkeys/register/options` (signed-in session `session`).
    pub async fn start_registration(
        &self,
        host: &ValidatedHostConfig,
        session: &SessionId,
    ) -> Result<PasskeyChallenge, PasskeyError> {
        let rp = relying_party(host)?;
        let existing: Vec<CredentialId> = self
            .store
            .list()
            .await?
            .into_iter()
            .filter(|r| r.credential.rp_id == rp.rp_id)
            .map(|r| CredentialId(r.credential_id))
            .collect();
        let origin = rp.origins.first().cloned().unwrap_or_default();
        let (challenge, state) = self.webauthn(&rp, &origin).start_registration(
            &self.config.user_handle,
            &self.config.user_name,
            &self.config.user_display_name,
            &existing,
        );
        let mut options = to_map(&challenge)?;
        // Discoverable credential, user verification required, any authenticator.
        options.insert(
            "authenticatorSelection".into(),
            serde_json::json!({
                "residentKey": "required",
                "requireResidentKey": true,
                "userVerification": "required"
            }),
        );
        options.insert("timeout".into(), self.timeout_ms());
        let challenge_id = self.remember(
            Ceremony::Registration {
                state,
                session_id: session.clone(),
            },
            rp.rp_id,
        )?;
        Ok(PasskeyChallenge {
            challenge_id,
            options,
        })
    }

    /// `POST /auth/passkeys/register/verify`. Rotate the session afterwards
    /// (privilege change).
    pub async fn finish_registration(
        &self,
        host: &ValidatedHostConfig,
        session: &SessionId,
        request: &PasskeyRegisterVerify,
    ) -> Result<PasskeyRecord, PasskeyError> {
        let pending = self.take_pending(&request.challenge_id)?;
        let Ceremony::Registration { state, session_id } = pending.ceremony else {
            return Err(PasskeyError::WrongCeremony);
        };
        if session_id != *session {
            return Err(PasskeyError::WrongCeremony);
        }
        let rp = relying_party(host)?;
        if rp.rp_id != pending.rp_id {
            return Err(PasskeyError::RelyingPartyChanged);
        }
        let name = clean_name(&request.name).ok_or(PasskeyError::InvalidName)?;
        let parsed = parse_registration(&request.credential)?;
        let origin = registered_origin(&rp, &parsed.client_data_json)?;
        let credential = self
            .webauthn(&rp, &origin)
            .finish_registration(&state, &parsed.response)
            .map_err(|e| map_library_error(&e))?;
        if credential.id.as_bytes() != parsed.credential_id.as_slice() {
            return Err(PasskeyError::MalformedCredential(
                "id does not match authenticator data",
            ));
        }
        if self
            .store
            .find_by_credential_id(credential.id.as_bytes())
            .await?
            .is_some()
        {
            return Err(PasskeyError::DuplicateCredential);
        }
        let record = PasskeyRecord {
            id: random_id()?,
            credential_id: credential.id.as_bytes().to_vec(),
            name,
            created_at: self.clock.now(),
            last_used_at: None,
            credential: StoredCredential {
                v: 1,
                rp_id: rp.rp_id,
                user_handle: b64url(&self.config.user_handle),
                public_key_cose: b64url(credential.public_key_cose.as_bytes()),
                counter: credential.counter,
                transports: credential.transports.clone(),
                aaguid: b64url(&credential.aaguid),
                backup_eligible: credential.backup_eligible,
                backup_state: credential.backup_state,
            },
        };
        match self.store.insert(record.clone()).await {
            Ok(()) => Ok(record),
            Err(StoreError::Conflict) => Err(PasskeyError::DuplicateCredential),
            Err(e) => Err(e.into()),
        }
    }

    /// `POST /auth/passkeys/login/options` (public, rate limited).
    pub fn start_authentication(
        &self,
        host: &ValidatedHostConfig,
    ) -> Result<PasskeyChallenge, PasskeyError> {
        let rp = relying_party(host)?;
        let origin = rp.origins.first().cloned().unwrap_or_default();
        let (challenge, state) = self.webauthn(&rp, &origin).start_authentication(&[]);
        let mut options = to_map(&challenge)?;
        options.insert("userVerification".into(), "required".into());
        options.insert("timeout".into(), self.timeout_ms());
        let challenge_id = self.remember(Ceremony::Authentication { state }, rp.rp_id)?;
        Ok(PasskeyChallenge {
            challenge_id,
            options,
        })
    }

    /// `POST /auth/passkeys/login/verify` (public, rate limited). On success
    /// the caller creates a session for `request.device_name`.
    pub async fn finish_authentication(
        &self,
        host: &ValidatedHostConfig,
        request: &PasskeyLoginVerify,
    ) -> Result<PasskeyRecord, PasskeyError> {
        let pending = self.take_pending(&request.challenge_id)?;
        let Ceremony::Authentication { mut state } = pending.ceremony else {
            return Err(PasskeyError::WrongCeremony);
        };
        let rp = relying_party(host)?;
        if rp.rp_id != pending.rp_id {
            return Err(PasskeyError::RelyingPartyChanged);
        }
        let parsed = parse_assertion(&request.credential)?;
        let record = self
            .store
            .find_by_credential_id(&parsed.credential_id)
            .await?
            .filter(|r| r.credential.rp_id == rp.rp_id)
            .ok_or(PasskeyError::UnknownCredential)?;
        let origin = registered_origin(&rp, &parsed.client_data_json)?;
        let stored = &record.credential;
        let user_handle = b64url_decode(&stored.user_handle)
            .ok_or(PasskeyError::Verification("stored_credential"))?;
        let cose = b64url_decode(&stored.public_key_cose)
            .ok_or(PasskeyError::Verification("stored_credential"))?;
        state.user_handle = Some(user_handle);
        let mut credential = PasskeyCredential::new(
            CredentialId(record.credential_id.clone()),
            CosePublicKey(cose),
            stored.counter,
        );
        credential.transports.clone_from(&stored.transports);
        credential.backup_eligible = stored.backup_eligible;
        credential.backup_state = stored.backup_state;
        let outcome = self
            .webauthn(&rp, &origin)
            .finish_authentication(&state, &parsed.response, &credential)
            .map_err(|e| map_library_error(&e))?;
        if !outcome.user_verified {
            return Err(PasskeyError::UserVerificationRequired);
        }
        let used = CredentialUse {
            counter: outcome.new_counter,
            backup_eligible: outcome.backup_eligible,
            backup_state: outcome.backup_state,
            used_at: self.clock.now(),
        };
        if !self
            .store
            .record_use(&record.id, stored.counter, used)
            .await?
        {
            return Err(PasskeyError::ConcurrentUse);
        }
        let mut record = record;
        record.credential.counter = used.counter;
        record.credential.backup_eligible = Some(used.backup_eligible);
        record.credential.backup_state = Some(used.backup_state);
        record.last_used_at = Some(used.used_at);
        Ok(record)
    }

    /// `GET /auth/passkeys`: every stored passkey, oldest first.
    pub async fn list(&self) -> Result<Vec<Passkey>, PasskeyError> {
        let mut records = self.store.list().await?;
        records.sort_by(|a, b| {
            a.created_at
                .cmp(&b.created_at)
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(records.iter().map(PasskeyRecord::to_contract).collect())
    }

    /// `DELETE /auth/passkeys/{id}`.
    pub async fn delete(&self, id: &str) -> Result<bool, PasskeyError> {
        Ok(self.store.delete(id).await?)
    }

    /// `ServerAuthMethods.passkeys`: available on this configuration and at
    /// least one passkey registered under its RP ID.
    pub async fn usable(&self, host: &ValidatedHostConfig) -> Result<bool, PasskeyError> {
        let Ok(rp) = relying_party(host) else {
            return Ok(false);
        };
        Ok(self
            .store
            .list()
            .await?
            .iter()
            .any(|r| r.credential.rp_id == rp.rp_id))
    }

    /// How many stored passkeys would stop working if the RP ID became
    /// `new_rp_id` (show this before applying a host change).
    pub async fn count_invalidated_by(&self, new_rp_id: Option<&str>) -> Result<u64, PasskeyError> {
        Ok(self
            .store
            .list()
            .await?
            .iter()
            .filter(|r| Some(r.credential.rp_id.as_str()) != new_rp_id)
            .count() as u64)
    }

    /// Deletes passkeys not bound to `new_rp_id`; returns how many.
    pub async fn delete_invalidated_by(
        &self,
        new_rp_id: Option<&str>,
    ) -> Result<u64, PasskeyError> {
        let mut n = 0;
        for r in self.store.list().await? {
            if Some(r.credential.rp_id.as_str()) != new_rp_id && self.store.delete(&r.id).await? {
                n += 1;
            }
        }
        Ok(n)
    }
}

/* ------------------------------------------------------------ parsing */

fn to_map(value: &impl Serialize) -> Result<Map<String, Value>, PasskeyError> {
    match serde_json::to_value(value) {
        Ok(Value::Object(m)) => Ok(m),
        _ => Err(PasskeyError::Verification("options_encoding")),
    }
}

fn clean_name(name: &str) -> Option<String> {
    let t = name.trim();
    if t.is_empty() || t.chars().any(char::is_control) {
        return None;
    }
    Some(t.chars().take(64).collect())
}

fn str_field<'a>(m: &'a Map<String, Value>, key: &'static str) -> Result<&'a str, PasskeyError> {
    match m.get(key) {
        Some(Value::String(s)) if !s.is_empty() && s.len() <= MAX_FIELD_CHARS => Ok(s),
        _ => Err(PasskeyError::MalformedCredential(key)),
    }
}

/// `(id as sent, decoded credential id, response object)`.
type Envelope<'a> = (String, Vec<u8>, &'a Map<String, Value>);

/// Checks the `PublicKeyCredential.toJSON()` envelope and returns the
/// decoded credential id and the `response` object.
fn envelope(credential: &Map<String, Value>) -> Result<Envelope<'_>, PasskeyError> {
    if str_field(credential, "type")? != "public-key" {
        return Err(PasskeyError::MalformedCredential("type"));
    }
    let id = str_field(credential, "id")?;
    if let Some(raw) = credential.get("rawId")
        && raw.as_str() != Some(id)
    {
        return Err(PasskeyError::MalformedCredential("rawId"));
    }
    let credential_id = b64url_decode(id)
        .filter(|b| !b.is_empty() && b.len() <= MAX_CREDENTIAL_ID_BYTES)
        .ok_or(PasskeyError::MalformedCredential("id"))?;
    let Some(Value::Object(response)) = credential.get("response") else {
        return Err(PasskeyError::MalformedCredential("response"));
    };
    Ok((id.to_owned(), credential_id, response))
}

struct ParsedRegistration {
    credential_id: Vec<u8>,
    client_data_json: String,
    response: RegistrationResponse,
}

fn parse_registration(credential: &Map<String, Value>) -> Result<ParsedRegistration, PasskeyError> {
    let (id, credential_id, response) = envelope(credential)?;
    let client_data_json = str_field(response, "clientDataJSON")?.to_owned();
    let attestation_object = str_field(response, "attestationObject")?.to_owned();
    let transports = match response.get("transports") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(a)) if a.len() <= 8 => a
            .iter()
            .map(|t| {
                t.as_str()
                    .filter(|s| !s.is_empty() && s.len() <= 32)
                    .map(str::to_owned)
                    .ok_or(PasskeyError::MalformedCredential("transports"))
            })
            .collect::<Result<_, _>>()?,
        Some(_) => return Err(PasskeyError::MalformedCredential("transports")),
    };
    let response = serde_json::from_value::<RegistrationResponse>(serde_json::json!({
        "id": id,
        "transports": transports,
        "attestationObject": attestation_object,
        "clientDataJSON": client_data_json,
    }))
    .map_err(|_| PasskeyError::MalformedCredential("response"))?;
    Ok(ParsedRegistration {
        credential_id,
        client_data_json,
        response,
    })
}

struct ParsedAssertion {
    credential_id: Vec<u8>,
    client_data_json: String,
    response: AuthenticationResponse,
}

fn parse_assertion(credential: &Map<String, Value>) -> Result<ParsedAssertion, PasskeyError> {
    let (id, credential_id, response) = envelope(credential)?;
    let client_data_json = str_field(response, "clientDataJSON")?.to_owned();
    let user_handle = match response.get("userHandle") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.len() <= 128 => Some(s.clone()),
        Some(_) => return Err(PasskeyError::MalformedCredential("userHandle")),
    };
    let response = serde_json::from_value::<AuthenticationResponse>(serde_json::json!({
        "id": id,
        "authenticatorData": str_field(response, "authenticatorData")?,
        "signature": str_field(response, "signature")?,
        "clientDataJSON": client_data_json,
        "userHandle": user_handle,
    }))
    .map_err(|_| PasskeyError::MalformedCredential("response"))?;
    Ok(ParsedAssertion {
        credential_id,
        client_data_json,
        response,
    })
}

/// The registered origin named by `clientDataJSON` (exact match), which the
/// library then verifies again together with type and challenge.
fn registered_origin(rp: &RelyingParty, client_data_json: &str) -> Result<String, PasskeyError> {
    #[derive(Deserialize)]
    struct ClientData {
        origin: String,
    }
    let raw = b64url_decode(client_data_json)
        .ok_or(PasskeyError::MalformedCredential("clientDataJSON"))?;
    let cd: ClientData = serde_json::from_slice(&raw)
        .map_err(|_| PasskeyError::MalformedCredential("clientDataJSON"))?;
    rp.origins
        .iter()
        .find(|o| constant_time_eq(o.as_bytes(), cd.origin.as_bytes()))
        .cloned()
        .ok_or(PasskeyError::OriginMismatch)
}
