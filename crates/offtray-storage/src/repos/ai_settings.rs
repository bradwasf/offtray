//! The owner's local AI settings: one row, off by default. Stored content
//! that no longer parses or validates reads as the defaults (AI off).

use offtray_contracts::ai::AiSettings;
use offtray_contracts::validate::Validate;
use rusqlite::{OptionalExtension, params};

use super::repo;
use crate::error::{Result, StorageError};
use crate::util;

repo!(
    /// Local AI settings (endpoint, model, enabled). The loopback rule for
    /// the endpoint is enforced by `offtray-ai` before saving and again
    /// before every connection.
    AiSettingsRepo,
    AiSettingsMut
);

impl AiSettingsRepo<'_> {
    /// The stored settings, or the defaults (off).
    pub fn get(&self) -> Result<AiSettings> {
        let stored: Option<String> = self
            .rx
            .conn
            .prepare_cached("SELECT json FROM ai_settings WHERE id = 1")?
            .query_row([], |r| r.get(0))
            .optional()?;
        Ok(stored
            .and_then(|s| serde_json::from_str::<AiSettings>(&s).ok())
            .filter(|s| s.validate().is_ok())
            .unwrap_or_default())
    }
}

impl AiSettingsMut<'_> {
    /// Replaces the settings (validated with the contracts rules).
    pub fn set(&self, settings: &AiSettings) -> Result<()> {
        settings
            .validate()
            .map_err(|_| StorageError::Validation("invalid AI settings"))?;
        self.tx.conn.execute(
            "INSERT INTO ai_settings (id, json, updated_at) VALUES (1, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET json = excluded.json, updated_at = excluded.updated_at",
            params![util::to_json(settings)?, self.tx.now],
        )?;
        Ok(())
    }
}
