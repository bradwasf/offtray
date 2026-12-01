//! Bring-your-own-client OAuth: pending authorizations live in memory only,
//! keyed by the unguessable `state` (single use), expire after the TTL and
//! are bounded in number. The completed authorization (tokens and client
//! details, including a client secret) travels into the account's
//! credentials in the secret store, never into the database.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use offtray_contracts::api::{OAuthAuthorization, OAuthStatus};
use offtray_contracts::capabilities::ProviderKind;
use offtray_contracts::ids::Instant;
use offtray_contracts::provider::SecretJson;

#[derive(Debug)]
struct Entry {
    authorization_id: String,
    state: String,
    kind: ProviderKind,
    pending: SecretJson,
    redirect_uri: String,
    authorization_url: String,
    created_at: Instant,
    status: OAuthStatus,
    state_used: bool,
    authorization: Option<SecretJson>,
    email: Option<String>,
    message: Option<String>,
}

/// What `complete_oauth` needs from an entry.
#[derive(Debug)]
pub(crate) struct PendingFlow {
    pub authorization_id: String,
    pub kind: ProviderKind,
    pub pending: SecretJson,
}

#[derive(Debug)]
pub(crate) struct OAuthRegistry {
    ttl: Duration,
    max: usize,
    entries: Mutex<Vec<Entry>>,
}

impl OAuthRegistry {
    pub(crate) fn new(ttl: Duration, max: usize) -> Self {
        Self {
            ttl,
            max: max.clamp(1, 256),
            entries: Mutex::new(Vec::new()),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Vec<Entry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn expired(&self, e: &Entry, now: Instant) -> bool {
        now.duration_since(e.created_at)
            .is_some_and(|age| age > self.ttl)
    }

    /// Drops entries long past their expiry (kept a while to report `expired`).
    fn prune(&self, entries: &mut Vec<Entry>, now: Instant) {
        let keep_for = self.ttl.saturating_mul(2);
        entries.retain(|e| {
            now.duration_since(e.created_at)
                .is_none_or(|age| age <= keep_for)
        });
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn insert(
        &self,
        authorization_id: String,
        state: String,
        kind: ProviderKind,
        pending: SecretJson,
        redirect_uri: String,
        authorization_url: String,
        now: Instant,
    ) -> OAuthAuthorization {
        let mut entries = self.lock();
        self.prune(&mut entries, now);
        while entries.len() >= self.max {
            entries.remove(0);
        }
        entries.push(Entry {
            authorization_id,
            state,
            kind,
            pending,
            redirect_uri,
            authorization_url,
            created_at: now,
            status: OAuthStatus::Pending,
            state_used: false,
            authorization: None,
            email: None,
            message: None,
        });
        let e = entries.last();
        e.map_or_else(
            || OAuthAuthorization {
                authorization_id: String::new(),
                authorization_url: None,
                redirect_uri: String::new(),
                status: OAuthStatus::Failed,
                email_address: None,
                message: None,
            },
            |e| self.view(e, now),
        )
    }

    fn view(&self, e: &Entry, now: Instant) -> OAuthAuthorization {
        let status = if e.status == OAuthStatus::Pending && self.expired(e, now) {
            OAuthStatus::Expired
        } else {
            e.status
        };
        OAuthAuthorization {
            authorization_id: e.authorization_id.clone(),
            authorization_url: (status == OAuthStatus::Pending)
                .then(|| e.authorization_url.clone()),
            redirect_uri: e.redirect_uri.clone(),
            status,
            email_address: e.email.clone(),
            message: e.message.clone(),
        }
    }

    pub(crate) fn get(&self, authorization_id: &str, now: Instant) -> Option<OAuthAuthorization> {
        let mut entries = self.lock();
        self.prune(&mut entries, now);
        entries
            .iter()
            .find(|e| e.authorization_id == authorization_id)
            .map(|e| self.view(e, now))
    }

    /// Consumes `state` (single use). `None` for an unknown, used or
    /// expired state.
    pub(crate) fn claim_state(&self, state: &str, now: Instant) -> Option<PendingFlow> {
        let mut entries = self.lock();
        self.prune(&mut entries, now);
        let found = entries.iter_mut().find(|e| {
            offtray_security::tokens::constant_time_eq(e.state.as_bytes(), state.as_bytes())
        })?;
        if found.state_used || found.status != OAuthStatus::Pending {
            return None;
        }
        found.state_used = true;
        let expired = now
            .duration_since(found.created_at)
            .is_some_and(|age| age > self.ttl);
        if expired {
            found.status = OAuthStatus::Expired;
            return None;
        }
        Some(PendingFlow {
            authorization_id: found.authorization_id.clone(),
            kind: found.kind,
            pending: found.pending.clone(),
        })
    }

    pub(crate) fn finish(
        &self,
        authorization_id: &str,
        status: OAuthStatus,
        authorization: Option<SecretJson>,
        email: Option<String>,
        message: Option<String>,
    ) {
        let mut entries = self.lock();
        if let Some(e) = entries
            .iter_mut()
            .find(|e| e.authorization_id == authorization_id)
        {
            e.status = status;
            e.authorization = authorization;
            e.email = email;
            e.message = message;
            // The PKCE verifier is no longer needed.
            e.pending = SecretJson::default();
        }
    }

    /// The completed authorization for account creation (not consumed).
    pub(crate) fn completed(
        &self,
        authorization_id: &str,
        now: Instant,
    ) -> Option<(ProviderKind, SecretJson)> {
        let mut entries = self.lock();
        self.prune(&mut entries, now);
        entries
            .iter()
            .find(|e| e.authorization_id == authorization_id && e.status == OAuthStatus::Complete)
            .and_then(|e| e.authorization.clone().map(|a| (e.kind, a)))
    }

    /// Single use: forgets an authorization once an account was created from it.
    pub(crate) fn remove(&self, authorization_id: &str) {
        self.lock()
            .retain(|e| e.authorization_id != authorization_id);
    }
}
