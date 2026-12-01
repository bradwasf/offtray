//! Authentication services of the server: sessions, one-time codes,
//! recovery codes and passkeys from `offtray-security`, persisted in
//! `offtray-storage`, plus the security event log.

pub mod codes;
pub mod stores;

use std::sync::Arc;
use std::time::Duration;

use offtray_contracts::api::{DeviceKind, SessionInfo};
use offtray_contracts::provider::Clock;
use offtray_contracts::{Instant, SessionId};
use offtray_security::SecretString;
use offtray_security::passkeys::{PasskeyConfig, PasskeyManager};
use offtray_security::recovery::RecoveryCodeManager;
use offtray_security::redact::SecurityEvent;
use offtray_security::sessions::{SessionConfig, SessionError, SessionManager, SessionRecord};
use offtray_storage::Store;
use serde_json::Value;

use self::codes::CodeService;
use self::stores::{StoragePasskeyStore, StorageRecoveryStore, StorageSessionStore};
use crate::meta;

/// How long after signing in a browser session may make sensitive changes
/// (host configuration, recovery-code regeneration, passkey registration and
/// removal, minting pairing codes, account removal). The time is the
/// session's `authenticated_at`: a pairing code passes on its minter's, and
/// rotation keeps it, so no credential the session can mint itself renews
/// it (security review F-01). Desktop sessions (bootstrap exchange over the app's private
/// pipe, renewed at every launch) are always allowed. See README.
pub const SENSITIVE_WINDOW: Duration = Duration::from_mins(60);

/// A session the server just issued: the token for the cookie (never
/// stored), the stored record and its CSRF token.
#[derive(Debug)]
pub struct IssuedSession {
    pub token: SecretString,
    pub record: SessionRecord,
    pub csrf_token: SecretString,
}

/// The authentication services.
#[derive(Debug)]
pub struct Auth {
    pub store: Store,
    pub sessions: SessionManager,
    pub recovery: RecoveryCodeManager,
    pub passkeys: PasskeyManager,
    pub codes: CodeService,
    pub clock: Arc<dyn Clock>,
}

impl Auth {
    /// `user_handle`: 16 opaque bytes for WebAuthn (derived from the server
    /// secret by the caller).
    pub fn new(
        store: Store,
        clock: Arc<dyn Clock>,
        user_handle: [u8; 16],
    ) -> Result<Self, SessionError> {
        let sessions = SessionManager::new(
            StorageSessionStore::new(store.clone()),
            SessionConfig::default(),
            Arc::clone(&clock),
        )?;
        let recovery =
            RecoveryCodeManager::new(StorageRecoveryStore::new(store.clone()), Arc::clone(&clock));
        let passkeys = PasskeyManager::new(
            StoragePasskeyStore::new(store.clone()),
            PasskeyConfig::new(user_handle),
            Arc::clone(&clock),
        );
        let codes = CodeService::new(store.clone(), Arc::clone(&clock));
        Ok(Self {
            store,
            sessions,
            recovery,
            passkeys,
            codes,
            clock,
        })
    }

    pub fn now(&self) -> Instant {
        self.clock.now()
    }

    /// Creates a session signed in now.
    pub async fn create_session(
        &self,
        kind: DeviceKind,
        device_name: &str,
    ) -> Result<IssuedSession, SessionError> {
        self.create_session_authenticated_at(kind, device_name, None)
            .await
    }

    /// Creates a session that inherits a sign-in time (a pairing code passes
    /// on its minter's; `None`: now).
    pub async fn create_session_authenticated_at(
        &self,
        kind: DeviceKind,
        device_name: &str,
        authenticated_at: Option<Instant>,
    ) -> Result<IssuedSession, SessionError> {
        let c = self
            .sessions
            .create_authenticated_at(kind, device_name, authenticated_at)
            .await?;
        Ok(IssuedSession {
            token: c.token,
            record: c.record,
            csrf_token: c.csrf_token,
        })
    }

    /// Rotates the session of `token` (privilege change, fixation defence).
    /// The sign-in time and the creation time are kept.
    pub async fn rotate_session(&self, token: &str) -> Result<Option<IssuedSession>, SessionError> {
        Ok(self.sessions.rotate(token).await?.map(|c| IssuedSession {
            token: c.token,
            record: c.record,
            csrf_token: c.csrf_token,
        }))
    }

    /// The contract view of a session.
    pub fn session_info(
        &self,
        record: &SessionRecord,
        csrf_token: &SecretString,
        mode: offtray_contracts::api::ServerMode,
        demo: bool,
    ) -> SessionInfo {
        SessionInfo {
            session_id: record.id.clone(),
            device_name: record.device_name.clone(),
            kind: record.kind,
            csrf_token: csrf_token.expose().to_owned(),
            expires_at: self.sessions.effective_expiry(record),
            server_version: meta::SERVER_VERSION.to_owned(),
            api_version: meta::API_VERSION.to_owned(),
            mode,
            demo,
        }
    }

    /// Whether a session may make sensitive changes now (see
    /// [`SENSITIVE_WINDOW`]).
    pub fn is_fresh(&self, record: &SessionRecord) -> bool {
        record.kind == DeviceKind::Desktop
            || self.sessions.authenticated_within(record, SENSITIVE_WINDOW)
    }

    /// Whether the session `id` still exists and is neither expired, idle
    /// nor revoked. Does not count as activity (no last-seen update).
    pub async fn session_alive(&self, id: &SessionId) -> bool {
        let id = id.clone();
        let now = self.now();
        let idle = self.sessions.config().idle_timeout;
        let row = self.store.read(move |rx| rx.sessions().get(&id)).await;
        match row {
            Ok(Some(s)) => {
                s.is_active(now) && offtray_security::clock::elapsed(s.last_seen_at, now) < idle
            }
            Ok(None) => false,
            // A failing store must not end streams by itself.
            Err(_) => true,
        }
    }

    /// Appends an event to the security event log. Never fails the request.
    pub async fn record(&self, event: SecurityEvent) {
        let kind = event.kind();
        let session = event.session_id().map(|s| s.as_str().to_owned());
        let account = event.account_id().cloned();
        let detail = match event.detail() {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        let result = self
            .store
            .transaction(move |tx| {
                tx.security_events()
                    .append(kind, session.as_deref(), account.as_ref(), &detail)
            })
            .await;
        if let Err(e) = result {
            tracing::warn!(
                event = kind,
                storage = e.code(),
                "could not record security event"
            );
        }
    }
}
