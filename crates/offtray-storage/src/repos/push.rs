//! Web Push: subscriptions (one per device session) and the single-row
//! push settings (owner preferences, VAPID public key).
//!
//! Endpoints are capability URLs and the keys belong to the browser: they
//! are stored only here (in the encrypted database), and
//! [`PushSubscriptionRecord`]'s `Debug` never prints them. The VAPID private
//! key is not stored in the database at all (the server keeps it in its
//! secret store).

use std::fmt;

use offtray_contracts::Instant;
use offtray_contracts::ids::SessionId;
use offtray_contracts::push::{
    PushPreferences, PushPreferencesPatch, PushServiceName, PushSubscriptionId,
    default_push_preferences,
};
use offtray_contracts::validate::Validate;
use rusqlite::{OptionalExtension, Row, params};

use super::{query_named, repo};
use crate::error::{Result, StorageError};
use crate::util::{self, id_col};

/* ------------------------------------------------------------ subscriptions */

repo!(
    /// Push subscriptions. At most one per device session: registering a
    /// new endpoint for a session replaces the session's previous one.
    PushSubscriptions,
    PushSubscriptionsMut
);

/// A stored subscription.
#[derive(Clone, PartialEq, Eq)]
pub struct PushSubscriptionRecord {
    pub id: PushSubscriptionId,
    pub session_id: SessionId,
    /// Capability URL: never log it.
    pub endpoint: String,
    pub service: PushServiceName,
    /// Uncompressed P-256 point (65 octets).
    pub p256dh: Vec<u8>,
    /// Authentication secret (16 octets).
    pub auth: Vec<u8>,
    pub created_at: Instant,
    pub last_success_at: Option<Instant>,
    pub last_failure_at: Option<Instant>,
    /// Consecutive failed deliveries (reset by a success).
    pub failures: u32,
}

impl fmt::Debug for PushSubscriptionRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PushSubscriptionRecord")
            .field("id", &self.id)
            .field("session_id", &self.session_id)
            .field("service", &self.service)
            .field("failures", &self.failures)
            .finish_non_exhaustive()
    }
}

/// Input of [`PushSubscriptionsMut::register`] (already validated by the
/// caller against the push-service allowlist).
#[derive(Clone)]
pub struct NewPushSubscription {
    pub session_id: SessionId,
    pub endpoint: String,
    pub service: PushServiceName,
    pub p256dh: Vec<u8>,
    pub auth: Vec<u8>,
}

impl fmt::Debug for NewPushSubscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewPushSubscription")
            .field("session_id", &self.session_id)
            .field("service", &self.service)
            .finish_non_exhaustive()
    }
}

/// What [`PushSubscriptionsMut::register`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Registered {
    /// Stored (new, or an existing endpoint updated and moved to the
    /// session). `replaced` counts the session's other subscriptions that
    /// were removed.
    Stored {
        record: PushSubscriptionRecord,
        replaced: u64,
    },
    /// Refused: `max_total` subscriptions exist already.
    Full,
}

const COLS: &str = "id, session_id, endpoint, service, p256dh, auth, created_at, last_success_at, last_failure_at, failures";

fn row(r: &Row<'_>) -> rusqlite::Result<PushSubscriptionRecord> {
    let service: String = r.get(3)?;
    Ok(PushSubscriptionRecord {
        id: id_col(r, 0)?,
        session_id: id_col(r, 1)?,
        endpoint: r.get(2)?,
        service: PushServiceName::parse(&service).ok_or_else(|| {
            rusqlite::Error::FromSqlConversionFailure(
                3,
                rusqlite::types::Type::Text,
                "unknown push service".into(),
            )
        })?,
        p256dh: r.get(4)?,
        auth: r.get(5)?,
        created_at: util::instant(r.get(6)?),
        last_success_at: util::opt_instant(r.get(7)?),
        last_failure_at: util::opt_instant(r.get(8)?),
        failures: u32::try_from(r.get::<_, i64>(9)?).unwrap_or(u32::MAX),
    })
}

impl PushSubscriptions<'_> {
    /// Every subscription, oldest first.
    pub fn list(&self) -> Result<Vec<PushSubscriptionRecord>> {
        query_named(
            self.rx.conn,
            &format!("SELECT {COLS} FROM push_subscriptions ORDER BY created_at, id"),
            &[],
            row,
        )
    }

    pub fn get(&self, id: &PushSubscriptionId) -> Result<Option<PushSubscriptionRecord>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!(
                "SELECT {COLS} FROM push_subscriptions WHERE id = ?1"
            ))?
            .query_row([id.as_str()], row)
            .optional()?)
    }

    /// The subscriptions of one session.
    pub fn for_session(&self, session: &SessionId) -> Result<Vec<PushSubscriptionRecord>> {
        query_named(
            self.rx.conn,
            &format!(
                "SELECT {COLS} FROM push_subscriptions WHERE session_id = :s ORDER BY created_at, id"
            ),
            &[(":s", &session.as_str())],
            row,
        )
    }

    pub fn count(&self) -> Result<u64> {
        let n: i64 = self
            .rx
            .conn
            .prepare_cached("SELECT count(*) FROM push_subscriptions")?
            .query_row([], |r| r.get(0))?;
        Ok(util::count(n))
    }
}

fn check(new: &NewPushSubscription) -> Result<()> {
    if new.endpoint.is_empty() || new.endpoint.len() > 2048 {
        return Err(StorageError::Validation(
            "push endpoint must be 1-2048 bytes",
        ));
    }
    if new.p256dh.len() != 65 || new.auth.len() != 16 {
        return Err(StorageError::Validation(
            "push subscription keys have the wrong size",
        ));
    }
    Ok(())
}

impl PushSubscriptionsMut<'_> {
    /// Stores `new` for its session in one step: an endpoint already known
    /// is updated and moved to the session; the session's other
    /// subscriptions are removed (one per session); a new endpoint is
    /// refused when `max_total` subscriptions exist. The session must exist
    /// and be active.
    pub fn register(&self, new: &NewPushSubscription, max_total: u64) -> Result<Registered> {
        check(new)?;
        let session = self
            .tx
            .sessions()
            .get(&new.session_id)?
            .filter(|s| s.is_active(self.tx.now()))
            .ok_or(StorageError::NotFound("session"))?;
        let service = util::enum_str(&new.service);
        let existing: Option<String> = self
            .tx
            .conn
            .prepare_cached("SELECT id FROM push_subscriptions WHERE endpoint = ?1")?
            .query_row([new.endpoint.as_str()], |r| r.get(0))
            .optional()?;
        let id = if let Some(id) = existing {
            self.tx.conn.execute(
                "UPDATE push_subscriptions SET session_id = ?1, service = ?2, p256dh = ?3, auth = ?4,
                   failures = 0 WHERE id = ?5",
                params![session.id.as_str(), service, new.p256dh, new.auth, id],
            )?;
            id
        } else {
            let others = u64::try_from(self.for_session(&session.id)?.len()).unwrap_or(u64::MAX);
            if self.count()?.saturating_sub(others) >= max_total {
                return Ok(Registered::Full);
            }
            let id = util::new_id()?;
            self.tx.conn.execute(
                "INSERT INTO push_subscriptions (id, session_id, endpoint, service, p256dh, auth, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    id,
                    session.id.as_str(),
                    new.endpoint,
                    service,
                    new.p256dh,
                    new.auth,
                    self.tx.now
                ],
            )?;
            id
        };
        let replaced = self.tx.conn.execute(
            "DELETE FROM push_subscriptions WHERE session_id = ?1 AND id <> ?2",
            params![session.id.as_str(), id],
        )?;
        let id = PushSubscriptionId::new(id)
            .map_err(|_| StorageError::Validation("generated id rejected"))?;
        let record = self
            .get(&id)?
            .ok_or(StorageError::NotFound("push subscription"))?;
        Ok(Registered::Stored {
            record,
            replaced: u64::try_from(replaced).unwrap_or(u64::MAX),
        })
    }

    pub fn delete(&self, id: &PushSubscriptionId) -> Result<bool> {
        Ok(self.tx.conn.execute(
            "DELETE FROM push_subscriptions WHERE id = ?1",
            [id.as_str()],
        )? > 0)
    }

    /// Removes every subscription (the VAPID key changed: they are bound to
    /// the old one).
    pub fn delete_all(&self) -> Result<u64> {
        let n = self.tx.conn.execute("DELETE FROM push_subscriptions", [])?;
        Ok(u64::try_from(n).unwrap_or(u64::MAX))
    }

    /// Moves a session's subscriptions to its successor (session rotation;
    /// call before revoking `old`).
    pub fn move_session(&self, old: &SessionId, new: &SessionId) -> Result<u64> {
        let n = self.tx.conn.execute(
            "UPDATE push_subscriptions SET session_id = ?1 WHERE session_id = ?2",
            params![new.as_str(), old.as_str()],
        )?;
        Ok(u64::try_from(n).unwrap_or(u64::MAX))
    }

    /// Records the outcome of a delivery attempt.
    pub fn record_delivery(&self, id: &PushSubscriptionId, ok: bool) -> Result<bool> {
        let sql = if ok {
            "UPDATE push_subscriptions SET last_success_at = ?1, failures = 0 WHERE id = ?2"
        } else {
            "UPDATE push_subscriptions SET last_failure_at = ?1, failures = failures + 1 WHERE id = ?2"
        };
        Ok(self
            .tx
            .conn
            .execute(sql, params![self.tx.now, id.as_str()])?
            > 0)
    }
}

/* ----------------------------------------------------------------- settings */

repo!(
    /// The single row of push settings.
    PushSettings,
    PushSettingsMut
);

impl PushSettings<'_> {
    /// The owner's push preferences (defaults when none are stored or the
    /// stored ones no longer validate).
    pub fn preferences(&self) -> Result<PushPreferences> {
        let stored: Option<String> = self
            .rx
            .conn
            .prepare_cached("SELECT preferences_json FROM push_settings WHERE id = 1")?
            .query_row([], |r| r.get(0))
            .optional()?;
        Ok(stored
            .and_then(|s| serde_json::from_str::<PushPreferences>(&s).ok())
            .filter(|p| p.validate().is_ok())
            .unwrap_or_else(default_push_preferences))
    }

    /// The VAPID public key (base64url), once one was created.
    pub fn vapid_public_key(&self) -> Result<Option<String>> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT vapid_public_key FROM push_settings WHERE id = 1")?
            .query_row([], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten())
    }
}

impl PushSettingsMut<'_> {
    fn ensure_row(&self) -> Result<()> {
        self.tx.conn.execute(
            "INSERT OR IGNORE INTO push_settings (id, preferences_json, updated_at) VALUES (1, ?1, ?2)",
            params![util::to_json(&default_push_preferences())?, self.tx.now],
        )?;
        Ok(())
    }

    /// Shallow merge, validated as a whole.
    pub fn patch_preferences(&self, patch: PushPreferencesPatch) -> Result<PushPreferences> {
        patch
            .validate()
            .map_err(|_| StorageError::Validation("invalid push preferences"))?;
        let mut next = self.preferences()?;
        next.apply(patch);
        next.validate()
            .map_err(|_| StorageError::Validation("invalid push preferences"))?;
        self.ensure_row()?;
        self.tx.conn.execute(
            "UPDATE push_settings SET preferences_json = ?1, updated_at = ?2 WHERE id = 1",
            params![util::to_json(&next)?, self.tx.now],
        )?;
        Ok(next)
    }

    /// Stores (or with `None` forgets) the VAPID public key.
    pub fn set_vapid_public_key(&self, key: Option<&str>) -> Result<()> {
        if key.is_some_and(|k| k.is_empty() || k.len() > 128) {
            return Err(StorageError::Validation(
                "VAPID public key must be 1-128 bytes",
            ));
        }
        self.ensure_row()?;
        self.tx.conn.execute(
            "UPDATE push_settings SET vapid_public_key = ?1, updated_at = ?2 WHERE id = 1",
            params![key, self.tx.now],
        )?;
        Ok(())
    }
}
