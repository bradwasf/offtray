//! Accounts and identities.

use offtray_contracts::capabilities::{ProviderCapabilities, ProviderKind};
use offtray_contracts::domain::{Account, Identity};
use offtray_contracts::ids::{AccountId, IdentityId, Instant};
use offtray_contracts::provider::ProviderIdentity;
use rusqlite::{OptionalExtension, Row, params};
use serde_json::Value;

use super::{blobs, repo};
use crate::blobs::BlobId;
use crate::error::{Result, StorageError};
use crate::util::{self, enum_col, enum_str, id_col, typed_id};

repo!(
    /// Accounts and their identities.
    Accounts,
    AccountsMut
);

/// Input of [`AccountsMut::create`].
#[derive(Debug, Clone)]
pub struct NewAccount {
    pub provider: ProviderKind,
    pub preset_id: Option<String>,
    pub display_name: String,
    pub email_address: String,
    /// 0-7.
    pub color_index: u8,
    /// Non-secret provider configuration (hosts, ports, options). Secrets go
    /// to the secret store; keys that look like credentials are refused.
    pub config: Value,
    pub capabilities: ProviderCapabilities,
}

/// Fields of [`AccountsMut::update`]; `None` keeps the current value.
#[derive(Debug, Clone, Default)]
pub struct AccountPatch {
    pub display_name: Option<String>,
    pub color_index: Option<u8>,
    pub paused: Option<bool>,
    pub config: Option<Value>,
    pub capabilities: Option<ProviderCapabilities>,
}

/// A stored account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountRecord {
    pub id: AccountId,
    pub provider: ProviderKind,
    pub preset_id: Option<String>,
    pub display_name: String,
    pub email_address: String,
    pub color_index: u8,
    pub config: Value,
    pub capabilities: ProviderCapabilities,
    pub paused: bool,
    pub created_at: Instant,
    pub updated_at: Instant,
}

const SELECT: &str = "SELECT id, provider, preset_id, display_name, email_address, color_index,
  config_json, capabilities_json, paused, created_at, updated_at FROM accounts";

fn to_record(r: &Row<'_>) -> rusqlite::Result<AccountRecord> {
    let caps: String = r.get(7)?;
    let capabilities = serde_json::from_str(&caps).map_err(|e| {
        rusqlite::Error::FromSqlConversionFailure(7, rusqlite::types::Type::Text, Box::new(e))
    })?;
    Ok(AccountRecord {
        id: id_col(r, 0)?,
        provider: enum_col(r, 1)?,
        preset_id: r.get(2)?,
        display_name: r.get(3)?,
        email_address: r.get(4)?,
        color_index: u8::try_from(r.get::<_, i64>(5)?).unwrap_or(0),
        config: util::from_json_or(r.get::<_, Option<String>>(6)?.as_deref(), Value::Null),
        capabilities,
        paused: r.get::<_, i64>(8)? == 1,
        created_at: util::instant(r.get(9)?),
        updated_at: util::instant(r.get(10)?),
    })
}

/// Refuse config objects that look like they carry credentials.
fn assert_no_secrets(value: &Value, depth: usize) -> Result<()> {
    const NEEDLES: [&str; 6] = [
        "pass",
        "secret",
        "token",
        "credential",
        "privatekey",
        "apikey",
    ];
    if depth > 8 {
        return Ok(());
    }
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                let norm: String = k
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .map(|c| c.to_ascii_lowercase())
                    .collect();
                if NEEDLES.iter().any(|n| norm.contains(n)) {
                    return Err(StorageError::Validation(
                        "account config must not contain credentials",
                    ));
                }
                assert_no_secrets(v, depth + 1)?;
            }
        }
        Value::Array(items) => {
            for v in items {
                assert_no_secrets(v, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

impl Accounts<'_> {
    pub fn get(&self, id: &AccountId) -> Result<Option<AccountRecord>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!("{SELECT} WHERE id = ?1"))?
            .query_row([id.as_str()], to_record)
            .optional()?)
    }

    pub fn list(&self) -> Result<Vec<AccountRecord>> {
        let mut stmt = self
            .rx
            .conn
            .prepare_cached(&format!("{SELECT} ORDER BY created_at, id"))?;
        let rows = stmt.query_map([], to_record)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn exists(&self, id: &AccountId) -> Result<bool> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT 1 FROM accounts WHERE id = ?1")?
            .exists([id.as_str()])?)
    }

    /// Identities of an account, default first.
    pub fn identities(&self, account: &AccountId) -> Result<Vec<Identity>> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT id, account_id, name, address, is_default, provider_confirmed, signature_text
             FROM identities WHERE account_id = ?1 ORDER BY is_default DESC, address, id",
        )?;
        let rows = stmt.query_map([account.as_str()], |r| {
            Ok(Identity {
                id: id_col(r, 0)?,
                account_id: id_col(r, 1)?,
                name: r.get(2)?,
                address: r.get(3)?,
                is_default: r.get::<_, i64>(4)? == 1,
                provider_confirmed: r.get::<_, i64>(5)? == 1,
                signature_text: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Provider key of an identity of `account`.
    pub fn identity_key(
        &self,
        account: &AccountId,
        identity: &IdentityId,
    ) -> Result<Option<String>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(
                "SELECT provider_key FROM identities WHERE id = ?1 AND account_id = ?2",
            )?
            .query_row([identity.as_str(), account.as_str()], |r| r.get(0))
            .optional()?)
    }

    /// The contracts `Account`, with identities and sync state.
    pub fn to_account(&self, id: &AccountId) -> Result<Option<Account>> {
        let Some(r) = self.get(id)? else {
            return Ok(None);
        };
        Ok(Some(Account {
            identities: self.identities(id)?,
            sync: self.rx.sync().state(id)?,
            id: r.id,
            provider: r.provider,
            preset_id: r.preset_id,
            display_name: r.display_name,
            email_address: r.email_address,
            color_index: r.color_index,
            capabilities: r.capabilities,
            created_at: r.created_at,
        }))
    }

    /// Every account as a contracts `Account`.
    pub fn list_accounts(&self) -> Result<Vec<Account>> {
        let mut out = Vec::new();
        for r in self.list()? {
            if let Some(a) = self.to_account(&r.id)? {
                out.push(a);
            }
        }
        Ok(out)
    }
}

impl AccountsMut<'_> {
    pub fn create(&self, input: NewAccount) -> Result<AccountRecord> {
        assert_no_secrets(&input.config, 0)?;
        if input.color_index > 7 {
            return Err(StorageError::Validation("colorIndex must be 0-7"));
        }
        let config = if input.config.is_null() {
            Value::Object(serde_json::Map::new())
        } else {
            input.config
        };
        let id: AccountId = typed_id()?;
        let now = self.tx.now;
        self.tx.conn.execute(
            "INSERT INTO accounts (id, provider, preset_id, display_name, email_address, color_index,
               config_json, capabilities_json, paused, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, ?9, ?9)",
            params![
                id.as_str(),
                enum_str(&input.provider),
                input.preset_id,
                input.display_name,
                input.email_address,
                i64::from(input.color_index),
                util::to_json(&config)?,
                util::to_json(&input.capabilities)?,
                now,
            ],
        )?;
        self.tx.conn.execute(
            "INSERT INTO sync_cursors (account_id, updated_at) VALUES (?1, ?2)",
            params![id.as_str(), now],
        )?;
        self.get(&id)?.ok_or(StorageError::NotFound("account"))
    }

    pub fn update(&self, id: &AccountId, patch: AccountPatch) -> Result<AccountRecord> {
        if let Some(c) = &patch.config {
            assert_no_secrets(c, 0)?;
        }
        if patch.color_index.is_some_and(|c| c > 7) {
            return Err(StorageError::Validation("colorIndex must be 0-7"));
        }
        let cur = self.get(id)?.ok_or(StorageError::NotFound("account"))?;
        self.tx.conn.execute(
            "UPDATE accounts SET display_name = ?1, color_index = ?2, paused = ?3, config_json = ?4,
               capabilities_json = ?5, updated_at = ?6 WHERE id = ?7",
            params![
                patch.display_name.unwrap_or(cur.display_name),
                i64::from(patch.color_index.unwrap_or(cur.color_index)),
                util::bool_int(patch.paused.unwrap_or(cur.paused)),
                util::to_json(&patch.config.unwrap_or(cur.config))?,
                util::to_json(&patch.capabilities.unwrap_or(cur.capabilities))?,
                self.tx.now,
                id.as_str(),
            ],
        )?;
        self.get(id)?.ok_or(StorageError::NotFound("account"))
    }

    /// Remove the account and purge ALL of its local data: messages, bodies,
    /// attachments, FTS rows, blobs (files deleted after commit),
    /// conversations, mailboxes, identities, drafts, outbox jobs, mutations,
    /// snoozes, cursors, correspondents and adapter state. Never touches the
    /// provider. The FTS index is optimized afterwards so purged terms are
    /// physically removed from its segments. Returns false if it did not exist.
    pub fn delete(&self, id: &AccountId) -> Result<bool> {
        if !self.exists(id)? {
            return Ok(false);
        }
        let c = self.tx.conn;
        c.execute(
            "DELETE FROM messages_fts WHERE rowid IN (SELECT pk FROM messages WHERE account_id = ?1)",
            [id.as_str()],
        )?;
        // Every blob of the account, registered or merely referenced.
        let mut blob_ids: Vec<String> = Vec::new();
        for sql in [
            "SELECT id FROM blobs WHERE account_id = ?1",
            "SELECT raw_blob_id FROM messages WHERE account_id = ?1 AND raw_blob_id IS NOT NULL",
            "SELECT a.blob_id FROM attachments a JOIN messages m ON m.id = a.message_id
               WHERE m.account_id = ?1 AND a.blob_id IS NOT NULL",
            "SELECT da.blob_id FROM draft_attachments da JOIN drafts d ON d.id = da.draft_id
               WHERE d.account_id = ?1",
            "SELECT raw_blob_id FROM send_jobs WHERE account_id = ?1 AND raw_blob_id IS NOT NULL",
        ] {
            let mut stmt = c.prepare_cached(sql)?;
            let rows = stmt.query_map([id.as_str()], |r| r.get::<_, String>(0))?;
            for r in rows {
                blob_ids.push(r?);
            }
        }
        blob_ids.sort();
        blob_ids.dedup();
        for b in blob_ids {
            if let Ok(bid) = BlobId::new(b) {
                blobs::forget(self.tx, &bid)?;
            }
        }
        c.execute("DELETE FROM accounts WHERE id = ?1", [id.as_str()])?;
        c.execute(
            "INSERT INTO messages_fts (messages_fts) VALUES ('optimize')",
            [],
        )?;
        Ok(true)
    }

    /// Replace the identities of an account with the provider's list
    /// (matched by provider key).
    pub fn set_identities(
        &self,
        account: &AccountId,
        list: &[ProviderIdentity],
    ) -> Result<Vec<Identity>> {
        if !self.exists(account)? {
            return Err(StorageError::NotFound("account"));
        }
        let keys: Vec<&str> = list.iter().map(|i| i.key.as_str()).collect();
        self.tx.conn.execute(
            "DELETE FROM identities WHERE account_id = ?1
             AND provider_key NOT IN (SELECT value FROM json_each(?2))",
            params![account.as_str(), util::to_json(&keys)?],
        )?;
        for i in list {
            let new_id: IdentityId = typed_id()?;
            self.tx.conn.execute(
                "INSERT INTO identities (id, account_id, provider_key, name, address, is_default, provider_confirmed)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT (account_id, provider_key) DO UPDATE SET name = excluded.name,
                   address = excluded.address, is_default = excluded.is_default,
                   provider_confirmed = excluded.provider_confirmed",
                params![
                    new_id.as_str(),
                    account.as_str(),
                    i.key,
                    i.name,
                    i.address,
                    util::bool_int(i.is_default),
                    util::bool_int(i.provider_confirmed),
                ],
            )?;
        }
        self.identities(account)
    }

    pub fn set_signature(&self, identity: &IdentityId, signature_text: Option<&str>) -> Result<()> {
        let n = self.tx.conn.execute(
            "UPDATE identities SET signature_text = ?1 WHERE id = ?2",
            params![signature_text, identity.as_str()],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound("identity"));
        }
        Ok(())
    }
}
