//! Single-row settings and small per-account state: owner preferences, the
//! security event log, host configuration and adapter-private state.

use offtray_contracts::api::UpdateHostConfig;
use offtray_contracts::domain::{Preferences as Prefs, PreferencesPatch, default_preferences};
use offtray_contracts::ids::{AccountId, Instant};
use offtray_contracts::validate::Validate;
use rusqlite::{OptionalExtension, params};
use serde_json::{Map, Value};

use super::{query_named, repo};
use crate::error::{Result, StorageError};
use crate::util;

/* -------------------------------------------------------------- preferences */

repo!(
    /// Single-owner preferences, validated with the contracts rules on every
    /// read and write.
    Preferences,
    PreferencesMut
);

impl Preferences<'_> {
    /// Stored values merged over the defaults (unknown or invalid stored
    /// content falls back to the defaults).
    pub fn get(&self) -> Result<Prefs> {
        let stored: Option<String> = self
            .rx
            .conn
            .prepare_cached("SELECT json FROM preferences WHERE id = 1")?
            .query_row([], |r| r.get(0))
            .optional()?;
        let defaults = default_preferences();
        let Some(stored) = stored else {
            return Ok(defaults);
        };
        let Ok(Value::Object(mut base)) = serde_json::to_value(&defaults) else {
            return Ok(defaults);
        };
        if let Ok(Value::Object(saved)) = serde_json::from_str::<Value>(&stored) {
            for (k, v) in saved {
                if base.contains_key(&k) {
                    base.insert(k, v);
                }
            }
        }
        match serde_json::from_value::<Prefs>(Value::Object(base)) {
            Ok(p) if p.validate().is_ok() => Ok(p),
            _ => Ok(defaults),
        }
    }
}

impl PreferencesMut<'_> {
    /// Shallow merge (like `PATCH /preferences`), validated as a whole.
    pub fn patch(&self, patch: PreferencesPatch) -> Result<Prefs> {
        patch
            .validate()
            .map_err(|_| StorageError::Validation("invalid preferences"))?;
        let mut next = self.get()?;
        next.apply(patch);
        next.validate()
            .map_err(|_| StorageError::Validation("invalid preferences"))?;
        self.tx.conn.execute(
            "INSERT INTO preferences (id, json, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET json = excluded.json, updated_at = excluded.updated_at",
            params![util::to_json(&next)?, self.tx.now],
        )?;
        Ok(next)
    }
}

/* ---------------------------------------------------------- security events */

repo!(
    /// Append-only security event log. `detail` holds only non-sensitive
    /// metadata (reason codes, counts, opaque ids): scalar values, at most 20
    /// keys of 64 characters, strings capped at 200 characters.
    SecurityEvents,
    SecurityEventsMut
);

#[derive(Debug, Clone, PartialEq)]
pub struct SecurityEvent {
    pub seq: i64,
    pub at: Instant,
    pub kind: String,
    pub session_id: Option<String>,
    pub account_id: Option<String>,
    pub detail: Map<String, Value>,
}

fn valid_event_type(t: &str) -> bool {
    let b = t.as_bytes();
    !b.is_empty()
        && b.len() <= 64
        && b[0].is_ascii_lowercase()
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'_')
}

impl SecurityEvents<'_> {
    /// Newest first; `before_seq` continues a listing.
    pub fn list(&self, limit: u32, before_seq: Option<i64>) -> Result<Vec<SecurityEvent>> {
        let limit = i64::from(limit.clamp(1, 1000));
        let before = before_seq.unwrap_or(i64::MAX);
        query_named(
            self.rx.conn,
            "SELECT seq, at, type, session_id, account_id, detail_json FROM security_events
             WHERE seq < :before ORDER BY seq DESC LIMIT :limit",
            &[(":before", &before), (":limit", &limit)],
            |r| {
                Ok(SecurityEvent {
                    seq: r.get(0)?,
                    at: util::instant(r.get(1)?),
                    kind: r.get(2)?,
                    session_id: r.get(3)?,
                    account_id: r.get(4)?,
                    detail: util::from_json_or(Some(&r.get::<_, String>(5)?), Map::new()),
                })
            },
        )
    }
}

impl SecurityEventsMut<'_> {
    pub fn append(
        &self,
        kind: &str,
        session_id: Option<&str>,
        account_id: Option<&AccountId>,
        detail: &Map<String, Value>,
    ) -> Result<i64> {
        if !valid_event_type(kind) {
            return Err(StorageError::Validation("invalid event type"));
        }
        let mut clean = Map::new();
        for (k, v) in detail.iter().take(20) {
            let v = match v {
                Value::String(s) => Value::String(util::truncate_chars(s, 200).to_owned()),
                Value::Number(_) | Value::Bool(_) | Value::Null => v.clone(),
                Value::Array(_) | Value::Object(_) => {
                    return Err(StorageError::Validation(
                        "event detail values must be scalars",
                    ));
                }
            };
            clean.insert(util::truncate_chars(k, 64).to_owned(), v);
        }
        self.tx.conn.execute(
            "INSERT INTO security_events (at, type, session_id, account_id, detail_json) VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                self.tx.now,
                kind,
                session_id.map(|s| util::truncate_chars(s, 64)),
                account_id.map(AccountId::as_str),
                util::to_json(&clean)?
            ],
        )?;
        Ok(self.tx.conn.last_insert_rowid())
    }

    pub fn prune(&self, older_than: Instant) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "DELETE FROM security_events WHERE at < ?1",
            [older_than.as_millis()],
        )? as u64)
    }
}

/* -------------------------------------------------------------- host config */

repo!(
    /// Origins the owner approved and the WebAuthn relying-party id. The
    /// server combines it with its runtime `ListenInfo` into `HostConfig`.
    HostConfigRepo,
    HostConfigMut
);

impl HostConfigRepo<'_> {
    /// Stored configuration; no origins and no RP id until the owner sets them.
    pub fn get(&self) -> Result<UpdateHostConfig> {
        let row: Option<(String, Option<String>)> = self
            .rx
            .conn
            .prepare_cached("SELECT origins_json, relying_party_id FROM host_config WHERE id = 1")?
            .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        Ok(match row {
            Some((origins, rp)) => UpdateHostConfig {
                origins: util::from_json_or(Some(&origins), Vec::new()),
                relying_party_id: rp,
            },
            None => UpdateHostConfig {
                origins: Vec::new(),
                relying_party_id: None,
            },
        })
    }
}

impl HostConfigMut<'_> {
    /// Replace the configuration (validated with the contracts rules).
    pub fn set(&self, config: &UpdateHostConfig) -> Result<()> {
        config
            .validate()
            .map_err(|_| StorageError::Validation("invalid host configuration"))?;
        self.tx.conn.execute(
            "INSERT INTO host_config (id, origins_json, relying_party_id, updated_at) VALUES (1, ?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET origins_json = excluded.origins_json,
               relying_party_id = excluded.relying_party_id, updated_at = excluded.updated_at",
            params![
                util::to_json(&config.origins)?,
                config.relying_party_id,
                self.tx.now
            ],
        )?;
        Ok(())
    }
}

/* ----------------------------------------------------- adapter-private state */

repo!(
    /// Small opaque adapter-private state per account (not credentials, not
    /// the cursor), purged with the account. See `StoreAdapterState`.
    AdapterState,
    AdapterStateMut
);

/// Largest adapter state value (characters).
pub const MAX_ADAPTER_STATE_CHARS: usize = 1 << 20;

impl AdapterState<'_> {
    pub fn get(&self, account: &AccountId) -> Result<Option<String>> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT value FROM adapter_state WHERE account_id = ?1")?
            .query_row([account.as_str()], |r| r.get(0))
            .optional()?)
    }
}

impl AdapterStateMut<'_> {
    pub fn set(&self, account: &AccountId, value: &str) -> Result<()> {
        if value.chars().count() > MAX_ADAPTER_STATE_CHARS {
            return Err(StorageError::Validation("adapter state too large"));
        }
        if !self.tx.accounts().exists(account)? {
            return Err(StorageError::NotFound("account"));
        }
        self.tx.conn.execute(
            "INSERT INTO adapter_state (account_id, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT (account_id) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![account.as_str(), value, self.tx.now],
        )?;
        Ok(())
    }

    pub fn clear(&self, account: &AccountId) -> Result<bool> {
        Ok(self.tx.conn.execute(
            "DELETE FROM adapter_state WHERE account_id = ?1",
            [account.as_str()],
        )? == 1)
    }
}
