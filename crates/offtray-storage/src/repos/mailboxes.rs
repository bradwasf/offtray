//! Folders and labels.

use offtray_contracts::domain::{Mailbox, MailboxRole};
use offtray_contracts::ids::{AccountId, MailboxId};
use offtray_contracts::provider::ProviderMailbox;
use rusqlite::{OptionalExtension, Row, params};

use super::{PLACEMENT_SQL, Scope, in_scope, messages, repo};
use crate::error::Result;
use crate::util::{self, enum_str, id_col, opt_enum_col, opt_id_col, typed_id};

repo!(
    /// Folders and labels of an account.
    Mailboxes,
    MailboxesMut
);

const SELECT: &str = "SELECT mb.id, mb.account_id, mb.kind, mb.role, mb.name, mb.path_json,
  p.id AS parent_id, mb.selectable, mb.unread_count, mb.total_count
FROM mailboxes mb
LEFT JOIN mailboxes p ON p.account_id = mb.account_id AND p.provider_key = mb.parent_key";

fn to_mailbox(r: &Row<'_>) -> rusqlite::Result<Mailbox> {
    Ok(Mailbox {
        id: id_col(r, 0)?,
        account_id: id_col(r, 1)?,
        kind: util::enum_col(r, 2)?,
        role: opt_enum_col(r, 3)?,
        name: r.get(4)?,
        path: util::from_json_or(Some(r.get::<_, String>(5)?.as_str()), Vec::new()),
        parent_id: opt_id_col(r, 6)?,
        selectable: r.get::<_, i64>(7)? == 1,
        unread_count: util::count(r.get(8)?),
        total_count: util::count(r.get(9)?),
    })
}

impl Mailboxes<'_> {
    pub fn get(&self, id: &MailboxId, scope: Scope<'_>) -> Result<Option<Mailbox>> {
        let m = self
            .rx
            .conn
            .prepare_cached(&format!("{SELECT} WHERE mb.id = ?1"))?
            .query_row([id.as_str()], to_mailbox)
            .optional()?;
        Ok(m.filter(|m| in_scope(scope, m.account_id.as_str())))
    }

    /// Mailboxes of one account, or of every account.
    pub fn list(&self, account: Option<&AccountId>) -> Result<Vec<Mailbox>> {
        let mut stmt = self.rx.conn.prepare_cached(&format!(
            "{SELECT} WHERE (?1 IS NULL OR mb.account_id = ?1) ORDER BY mb.account_id, mb.path_json, mb.id"
        ))?;
        let rows = stmt.query_map([account.map(AccountId::as_str)], to_mailbox)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn id_by_key(&self, account: &AccountId, key: &str) -> Result<Option<MailboxId>> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT id FROM mailboxes WHERE account_id = ?1 AND provider_key = ?2")?
            .query_row([account.as_str(), key], |r| id_col(r, 0))
            .optional()?)
    }

    /// Account and provider key of a mailbox (for building provider mutations).
    pub fn key_of(&self, id: &MailboxId, scope: Scope<'_>) -> Result<Option<(AccountId, String)>> {
        let r: Option<(AccountId, String)> = self
            .rx
            .conn
            .prepare_cached("SELECT account_id, provider_key FROM mailboxes WHERE id = ?1")?
            .query_row([id.as_str()], |r| Ok((id_col(r, 0)?, r.get(1)?)))
            .optional()?;
        Ok(r.filter(|(a, _)| in_scope(scope, a.as_str())))
    }

    /// The first mailbox holding a role in an account (e.g. the archive folder).
    pub fn by_role(&self, account: &AccountId, role: MailboxRole) -> Result<Option<Mailbox>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(&format!(
                "{SELECT} WHERE mb.account_id = ?1 AND mb.role = ?2 ORDER BY mb.id LIMIT 1"
            ))?
            .query_row([account.as_str(), enum_str(&role).as_str()], to_mailbox)
            .optional()?)
    }
}

impl MailboxesMut<'_> {
    /// Create or update by provider key. A role change recomputes the
    /// placement of every member.
    pub fn upsert(&self, account: &AccountId, m: &ProviderMailbox) -> Result<MailboxId> {
        let c = self.tx.conn;
        let role = m.role.map(|r| enum_str(&r));
        let path = util::to_json(&m.path)?;
        let existing: Option<(MailboxId, Option<String>)> = c
            .prepare_cached(
                "SELECT id, role FROM mailboxes WHERE account_id = ?1 AND provider_key = ?2",
            )?
            .query_row([account.as_str(), m.key.as_str()], |r| {
                Ok((id_col(r, 0)?, r.get(1)?))
            })
            .optional()?;
        if let Some((id, old_role)) = existing {
            c.execute(
                "UPDATE mailboxes SET kind = ?1, role = ?2, name = ?3, path_json = ?4, parent_key = ?5,
                   selectable = ?6 WHERE id = ?7",
                params![
                    enum_str(&m.kind),
                    role,
                    m.name,
                    path,
                    m.parent_key,
                    util::bool_int(m.selectable),
                    id.as_str()
                ],
            )?;
            if old_role != role {
                self.recompute_members(id.as_str())?;
            }
            return Ok(id);
        }
        let id: MailboxId = typed_id()?;
        c.execute(
            "INSERT INTO mailboxes (id, account_id, provider_key, kind, role, name, path_json, parent_key, selectable)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                id.as_str(),
                account.as_str(),
                m.key,
                enum_str(&m.kind),
                role,
                m.name,
                path,
                m.parent_key,
                util::bool_int(m.selectable)
            ],
        )?;
        Ok(id)
    }

    fn recompute_members(&self, mailbox_id: &str) -> Result<()> {
        let rows: Vec<(String, String)> = {
            let mut stmt = self.tx.conn.prepare_cached(
                "SELECT m.id, m.conversation_id FROM message_mailboxes mm
                 JOIN messages m ON m.id = mm.message_id WHERE mm.mailbox_id = ?1",
            )?;
            let it = stmt.query_map([mailbox_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let mut place = self.tx.conn.prepare_cached(PLACEMENT_SQL)?;
        for (mid, cid) in rows {
            place.execute([mid.as_str()])?;
            self.tx.mark_dirty(&cid);
        }
        Ok(())
    }

    /// The mailbox no longer exists. For a folder its message copies are
    /// removed with it; for a label only the memberships go.
    pub fn remove(&self, account: &AccountId, key: &str) -> Result<bool> {
        let Some((id, kind)) = self.find(account, key)? else {
            return Ok(false);
        };
        self.drop_locations(&id, &kind)?;
        self.tx
            .conn
            .execute("DELETE FROM mailboxes WHERE id = ?1", [id.as_str()])?;
        Ok(true)
    }

    /// IMAP UIDVALIDITY reset: every message key previously reported for this
    /// mailbox is invalid. Folder copies are removed (their RFC Message-IDs
    /// are tombstoned so re-synced copies rejoin their conversation); label
    /// memberships are dropped. App-local data is preserved: conversations
    /// with drafts, pins, priority, snoozes or pending mutations are retained
    /// even if they become empty, and drafts and mutations are untouched. The
    /// mailbox row stays. Returns the number of messages removed.
    pub fn drop_all_locations(&self, account: &AccountId, key: &str) -> Result<u64> {
        match self.find(account, key)? {
            Some((id, kind)) => self.drop_locations(&id, &kind),
            None => Ok(0),
        }
    }

    fn find(&self, account: &AccountId, key: &str) -> Result<Option<(String, String)>> {
        Ok(self
            .tx
            .conn
            .prepare_cached(
                "SELECT id, kind FROM mailboxes WHERE account_id = ?1 AND provider_key = ?2",
            )?
            .query_row([account.as_str(), key], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?)
    }

    fn drop_locations(&self, id: &str, kind: &str) -> Result<u64> {
        if kind == "folder" {
            return messages::remove_all_in_mailbox(self.tx, id);
        }
        let rows: Vec<(String, String)> = {
            let mut stmt = self.tx.conn.prepare_cached(
                "SELECT m.id, m.conversation_id FROM message_mailboxes mm
                 JOIN messages m ON m.id = mm.message_id WHERE mm.mailbox_id = ?1",
            )?;
            let it = stmt.query_map([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        self.tx
            .conn
            .execute("DELETE FROM message_mailboxes WHERE mailbox_id = ?1", [id])?;
        let mut place = self.tx.conn.prepare_cached(PLACEMENT_SQL)?;
        for (mid, cid) in rows {
            place.execute([mid.as_str()])?;
            self.tx.mark_dirty(&cid);
        }
        Ok(0)
    }
}
