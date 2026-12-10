//! App-only folders, routing rules and conversation membership (ADR 0025).
//!
//! Folders are metadata in this store like pins and snoozes: nothing here
//! ever reaches a provider. A conversation has at most one
//! `conversation_folders` row: a folder, or an **opt-out** (`folder_id`
//! `NULL`, recorded when the owner takes it out of a folder by hand) that
//! keeps rules from filing it again.
//!
//! # Routing
//!
//! [`FoldersMut::route_new_message`] runs inside the sync batch that
//! inserted the message. A rule fires only when the message is
//! inbox-placed and its conversation has no row here. Precedence is by
//! specificity: `sender`, then the longest matching `domain` (the From
//! domain or a parent of it), then `topic`; for the same kind and value an
//! account-specific rule beats an every-account rule. Matching compares
//! the stored, lowercased `messages.from_address` / `from_domain` / `topic`
//! with rule values through bound parameters; rule values are never
//! patterns.
//!
//! # The folder view
//!
//! A folder lists its conversations that are not snoozed and not only in
//! trash or junk ([`FOLDER_VIEW_SQL`]); `Folder.unread_count`,
//! `Folder.total_count` and `ViewCounts.folders` count exactly that set.

use std::collections::HashMap;

use offtray_contracts::folders::{
    FOLDER_COLOR_MAX, Folder, FolderName, FolderRule, FolderRuleKind, MAX_APPLY_TO_EXISTING,
    MAX_FOLDER_RULES, MAX_FOLDERS, Topic, folder_name_fits,
};
use offtray_contracts::ids::{AccountId, ConversationId, FolderId, FolderRuleId, MessageId};
use rusqlite::{Connection, OptionalExtension, Row, params};

use super::{Scope, execute_named, query_named, repo};
use crate::error::{Result, StorageError};
use crate::tx::{Rx, Tx};
use crate::util::{self, id_col, opt_id_col, typed_id};

repo!(
    /// App-only folders, their rules and conversation membership.
    Folders,
    FoldersMut
);

/// A conversation's folder state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Membership {
    /// Filed in this folder.
    Folder(FolderId),
    /// Taken out of a folder by hand: rules do not file it again.
    OptedOut,
}

/// Where [`FoldersMut::route_new_message`] filed a conversation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routed {
    pub conversation_id: ConversationId,
    pub folder_id: FolderId,
    /// The folder keeps its conversations out of the Inbox (and new mail
    /// routed there does not notify).
    pub skip_inbox: bool,
}

/// Changes to a folder. `None` keeps a field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FolderPatch {
    /// Trimmed by the store.
    pub name: Option<String>,
    pub color_index: Option<u8>,
    pub skip_inbox: Option<bool>,
    /// Moves the folder (clamped to the last position) and renumbers the rest.
    pub position: Option<u64>,
}

/// A rule to create. `value` must already be normalized (see
/// `offtray_mail::folders::normalize_rule_value`); the store checks only
/// its length and, for `topic`, that it names a topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewFolderRule {
    pub kind: FolderRuleKind,
    pub value: String,
    pub account_id: Option<AccountId>,
    /// Also file existing inbox conversations with no folder row (at most
    /// [`MAX_APPLY_TO_EXISTING`], newest first).
    pub apply_to_existing: bool,
}

/// What [`FoldersMut::create_rule`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedRule {
    pub rule: FolderRule,
    /// Existing conversations filed because of `apply_to_existing`.
    pub filed: Vec<ConversationId>,
}

/// The folder view's predicate over `c` (conversations), `cf`
/// (`conversation_folders`) and `s` (the active snooze), binding `:folder`
/// and `:now`.
pub(crate) const FOLDER_VIEW_SQL: &str = "cf.folder_id = :folder
  AND (s.wake_at IS NULL OR s.wake_at <= :now)
  AND c.message_count > c.n_trash + c.n_junk";

/// Conversations each folder's view lists, and how many of them have
/// unread mail: `folder id -> (total, unread)`.
const FOLDER_COUNTS_SQL: &str = "
SELECT cf.folder_id, count(*), coalesce(sum(c.unread_count > 0), 0)
FROM conversation_folders cf
JOIN conversations c ON c.id = cf.conversation_id
LEFT JOIN snoozes s ON s.conversation_id = c.id AND s.state = 'active'
WHERE cf.folder_id IS NOT NULL
  AND c.message_count > 0
  AND c.message_count > c.n_trash + c.n_junk
  AND (s.wake_at IS NULL OR s.wake_at <= :now)
GROUP BY cf.folder_id";

pub(crate) fn folder_counts(rx: &Rx<'_>) -> Result<HashMap<String, (u64, u64)>> {
    let rows = query_named(rx.conn, FOLDER_COUNTS_SQL, &[(":now", &rx.now)], |r| {
        Ok((
            r.get::<_, String>(0)?,
            util::count(r.get(1)?),
            util::count(r.get(2)?),
        ))
    })?;
    Ok(rows.into_iter().map(|(id, t, u)| (id, (t, u))).collect())
}

/// Ids of every folder, by position.
pub(crate) fn folder_ids(rx: &Rx<'_>) -> Result<Vec<String>> {
    let mut stmt = rx
        .conn
        .prepare_cached("SELECT id FROM folders ORDER BY position, id")?;
    let it = stmt.query_map([], |r| r.get::<_, String>(0))?;
    Ok(it.collect::<rusqlite::Result<_>>()?)
}

/* ---------------------------------------------------------------- senders */

/// Most labels a From domain is split into for matching.
const MAX_DOMAIN_LABELS: usize = 127;

/// The stored, structured From values of an address: the address trimmed
/// and lowercased, and its domain (after the last `@`, without a trailing
/// dot). `None` when the address is empty or longer than 320 bytes.
pub fn sender_values(address: &str) -> Option<(String, Option<String>)> {
    let address = address.trim();
    if address.is_empty() || address.len() > 320 {
        return None;
    }
    let lower = address.to_lowercase();
    match lower.rsplit_once('@') {
        Some((local, domain)) => {
            let domain = domain.trim_end_matches('.');
            if domain.is_empty() {
                Some((lower.clone(), None))
            } else {
                Some((format!("{local}@{domain}"), Some(domain.to_owned())))
            }
        }
        None => Some((lower, None)),
    }
}

/// `a.b.example.com` -> `a.b.example.com`, `b.example.com`, `example.com`, `com`.
fn domain_suffixes(domain: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = domain;
    while !rest.is_empty() && out.len() < MAX_DOMAIN_LABELS {
        out.push(rest);
        match rest.split_once('.') {
            Some((_, tail)) => rest = tail,
            None => break,
        }
    }
    out
}

/// Fill `from_address` / `from_domain` of messages stored before migration
/// 9, in batches by primary key.
pub(crate) fn backfill_senders(conn: &Connection) -> Result<()> {
    let mut last: i64 = i64::MIN;
    loop {
        let batch: Vec<(i64, Option<String>)> = {
            let mut stmt = conn.prepare_cached(
                "SELECT pk, from_json FROM messages WHERE pk > ?1 ORDER BY pk LIMIT 1000",
            )?;
            let it = stmt.query_map([last], |r| Ok((r.get(0)?, r.get(1)?)))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let Some((tail, _)) = batch.last() else {
            return Ok(());
        };
        last = *tail;
        let mut update = conn.prepare_cached(
            "UPDATE messages SET from_address = ?1, from_domain = ?2 WHERE pk = ?3",
        )?;
        for (pk, from_json) in &batch {
            let from: Option<offtray_contracts::domain::EmailAddress> =
                util::from_json_or(from_json.as_deref(), None);
            if let Some((address, domain)) = from.and_then(|f| sender_values(&f.address)) {
                update.execute(params![address, domain, pk])?;
            }
        }
    }
}

/* ------------------------------------------------------------------- rows */

struct FolderRow {
    id: FolderId,
    name: String,
    color_index: i64,
    skip_inbox: bool,
    position: i64,
    created_at: i64,
    updated_at: i64,
}

const FOLDER_SELECT: &str =
    "SELECT id, name, color_index, skip_inbox, position, created_at, updated_at FROM folders";

fn folder_row(r: &Row<'_>) -> rusqlite::Result<FolderRow> {
    Ok(FolderRow {
        id: id_col(r, 0)?,
        name: r.get(1)?,
        color_index: r.get(2)?,
        skip_inbox: r.get::<_, i64>(3)? == 1,
        position: r.get(4)?,
        created_at: r.get(5)?,
        updated_at: r.get(6)?,
    })
}

const RULE_SELECT: &str =
    "SELECT id, folder_id, kind, value, account_id, created_at FROM folder_rules";

fn rule_row(r: &Row<'_>) -> rusqlite::Result<FolderRule> {
    let kind: String = r.get(2)?;
    let kind = FolderRuleKind::parse(&kind).ok_or_else(|| {
        rusqlite::Error::FromSqlConversionFailure(
            2,
            rusqlite::types::Type::Text,
            "unknown rule kind".into(),
        )
    })?;
    Ok(FolderRule {
        id: id_col(r, 0)?,
        folder_id: id_col(r, 1)?,
        kind,
        value: r.get(3)?,
        account_id: opt_id_col(r, 4)?,
        created_at: util::instant(r.get(5)?),
    })
}

fn to_folder(row: FolderRow, rules: Vec<FolderRule>, counts: (u64, u64)) -> Folder {
    Folder {
        id: row.id,
        name: FolderName(row.name),
        color_index: u8::try_from(row.color_index.clamp(0, 7)).unwrap_or(0),
        skip_inbox: row.skip_inbox,
        position: util::count(row.position),
        unread_count: counts.1,
        total_count: counts.0,
        rules,
        created_at: util::instant(row.created_at),
        updated_at: util::instant(row.updated_at),
    }
}

/// The case-insensitive key a name is unique by.
fn name_key(name: &str) -> String {
    name.to_lowercase()
}

/// A trimmed name that fits, or `Validation`.
fn checked_name(name: &str) -> Result<String> {
    let name = name.trim();
    if folder_name_fits(name) && !name.chars().any(char::is_control) {
        Ok(name.to_owned())
    } else {
        Err(StorageError::Validation("folder name"))
    }
}

/* ------------------------------------------------------------------- read */

impl Folders<'_> {
    /// Every folder with its rules (oldest first) and counts, by position.
    pub fn list(&self) -> Result<Vec<Folder>> {
        let rows: Vec<FolderRow> = {
            let mut stmt = self
                .rx
                .conn
                .prepare_cached(&format!("{FOLDER_SELECT} ORDER BY position, id"))?;
            let it = stmt.query_map([], folder_row)?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let mut rules: HashMap<String, Vec<FolderRule>> = HashMap::new();
        {
            let mut stmt = self
                .rx
                .conn
                .prepare_cached(&format!("{RULE_SELECT} ORDER BY folder_id, created_at, id"))?;
            for r in stmt.query_map([], rule_row)? {
                let r = r?;
                rules
                    .entry(r.folder_id.as_str().to_owned())
                    .or_default()
                    .push(r);
            }
        }
        let counts = folder_counts(self.rx)?;
        Ok(rows
            .into_iter()
            .map(|row| {
                let id = row.id.as_str().to_owned();
                let c = counts.get(&id).copied().unwrap_or((0, 0));
                to_folder(row, rules.remove(&id).unwrap_or_default(), c)
            })
            .collect())
    }

    /// One folder with its rules and counts.
    pub fn get(&self, id: &FolderId) -> Result<Option<Folder>> {
        let row = self
            .rx
            .conn
            .prepare_cached(&format!("{FOLDER_SELECT} WHERE id = ?1"))?
            .query_row([id.as_str()], folder_row)
            .optional()?;
        let Some(row) = row else {
            return Ok(None);
        };
        let rules: Vec<FolderRule> = {
            let mut stmt = self.rx.conn.prepare_cached(&format!(
                "{RULE_SELECT} WHERE folder_id = ?1 ORDER BY created_at, id"
            ))?;
            let it = stmt.query_map([id.as_str()], rule_row)?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let counts = folder_counts(self.rx)?
            .get(id.as_str())
            .copied()
            .unwrap_or((0, 0));
        Ok(Some(to_folder(row, rules, counts)))
    }

    pub fn exists(&self, id: &FolderId) -> Result<bool> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT 1 FROM folders WHERE id = ?1")?
            .exists([id.as_str()])?)
    }

    /// Number of folders.
    pub fn count(&self) -> Result<u64> {
        Ok(util::count(self.rx.conn.query_row(
            "SELECT count(*) FROM folders",
            [],
            |r| r.get(0),
        )?))
    }

    /// The folder state of a conversation (`None`: no row).
    pub fn membership(&self, conversation: &ConversationId) -> Result<Option<Membership>> {
        let row: Option<Option<String>> = self
            .rx
            .conn
            .prepare_cached(
                "SELECT folder_id FROM conversation_folders WHERE conversation_id = ?1",
            )?
            .query_row([conversation.as_str()], |r| r.get(0))
            .optional()?;
        Ok(match row {
            None => None,
            Some(None) => Some(Membership::OptedOut),
            Some(Some(f)) => Some(Membership::Folder(
                FolderId::new(f).map_err(|_| StorageError::Validation("stored id"))?,
            )),
        })
    }

    /// True when the conversation is in a folder with `skip_inbox`.
    pub fn skips_inbox(&self, conversation: &ConversationId) -> Result<bool> {
        Ok(self
            .rx
            .conn
            .prepare_cached(
                "SELECT 1 FROM conversation_folders cf JOIN folders f ON f.id = cf.folder_id
                 WHERE cf.conversation_id = ?1 AND f.skip_inbox = 1",
            )?
            .exists([conversation.as_str()])?)
    }
}

/* ------------------------------------------------------------------ write */

impl FoldersMut<'_> {
    fn require(&self, id: &FolderId) -> Result<()> {
        if self.exists(id)? {
            Ok(())
        } else {
            Err(StorageError::NotFound("folder"))
        }
    }

    fn name_taken(&self, key: &str, except: Option<&FolderId>) -> Result<bool> {
        Ok(self
            .tx
            .conn
            .prepare_cached("SELECT 1 FROM folders WHERE name_key = ?1 AND id IS NOT ?2")?
            .exists(params![key, except.map(FolderId::as_str)])?)
    }

    /// A new folder, placed last. `Conflict` when the name is taken
    /// (ignoring case) or [`MAX_FOLDERS`] exist.
    pub fn create(&self, name: &str, color_index: u8, skip_inbox: bool) -> Result<Folder> {
        let name = checked_name(name)?;
        if color_index > FOLDER_COLOR_MAX {
            return Err(StorageError::Validation("folder colour"));
        }
        let key = name_key(&name);
        if self.name_taken(&key, None)? {
            return Err(StorageError::Conflict(
                "A folder with this name already exists.",
            ));
        }
        let count = self.count()?;
        if usize::try_from(count).unwrap_or(usize::MAX) >= MAX_FOLDERS {
            return Err(StorageError::Conflict(
                "The limit of 100 folders is reached.",
            ));
        }
        let id: FolderId = typed_id()?;
        self.tx.conn.execute(
            "INSERT INTO folders (id, name, name_key, color_index, skip_inbox, position,
               created_at, updated_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
            params![
                id.as_str(),
                name,
                key,
                i64::from(color_index),
                util::bool_int(skip_inbox),
                util::sql_u64(count),
                self.tx.now
            ],
        )?;
        self.get(&id)?.ok_or(StorageError::NotFound("folder"))
    }

    /// Apply `patch`. `NotFound` for an unknown folder, `Conflict` for a
    /// name another folder has.
    pub fn update(&self, id: &FolderId, patch: &FolderPatch) -> Result<Folder> {
        self.require(id)?;
        let c = self.tx.conn;
        if let Some(name) = &patch.name {
            let name = checked_name(name)?;
            let key = name_key(&name);
            if self.name_taken(&key, Some(id))? {
                return Err(StorageError::Conflict(
                    "A folder with this name already exists.",
                ));
            }
            c.execute(
                "UPDATE folders SET name = ?1, name_key = ?2 WHERE id = ?3",
                params![name, key, id.as_str()],
            )?;
        }
        if let Some(color) = patch.color_index {
            if color > FOLDER_COLOR_MAX {
                return Err(StorageError::Validation("folder colour"));
            }
            c.execute(
                "UPDATE folders SET color_index = ?1 WHERE id = ?2",
                params![i64::from(color), id.as_str()],
            )?;
        }
        if let Some(skip) = patch.skip_inbox {
            c.execute(
                "UPDATE folders SET skip_inbox = ?1 WHERE id = ?2",
                params![util::bool_int(skip), id.as_str()],
            )?;
        }
        if let Some(position) = patch.position {
            let mut order = folder_ids(self.tx)?;
            order.retain(|f| f != id.as_str());
            let at = usize::try_from(position)
                .unwrap_or(usize::MAX)
                .min(order.len());
            order.insert(at, id.as_str().to_owned());
            self.renumber(&order)?;
        }
        c.execute(
            "UPDATE folders SET updated_at = ?1 WHERE id = ?2",
            params![self.tx.now, id.as_str()],
        )?;
        self.get(id)?.ok_or(StorageError::NotFound("folder"))
    }

    fn renumber(&self, order: &[String]) -> Result<()> {
        let mut stmt = self.tx.conn.prepare_cached(
            "UPDATE folders SET position = ?1 WHERE id = ?2 AND position IS NOT ?1",
        )?;
        for (i, f) in order.iter().enumerate() {
            stmt.execute(params![i64::try_from(i).unwrap_or(i64::MAX), f])?;
        }
        Ok(())
    }

    /// Delete a folder with its rules and memberships (its conversations
    /// return to the Inbox). Returns the conversations that were in it;
    /// `NotFound` for an unknown folder.
    pub fn delete(&self, id: &FolderId) -> Result<Vec<ConversationId>> {
        self.require(id)?;
        let members: Vec<ConversationId> = {
            let mut stmt = self.tx.conn.prepare_cached(
                "SELECT conversation_id FROM conversation_folders WHERE folder_id = ?1",
            )?;
            let it = stmt.query_map([id.as_str()], |r| id_col(r, 0))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        // Memberships first: the cascade would do it, but an explicit
        // delete keeps them from ever turning into opt-outs.
        self.tx.conn.execute(
            "DELETE FROM conversation_folders WHERE folder_id = ?1",
            [id.as_str()],
        )?;
        self.tx
            .conn
            .execute("DELETE FROM folders WHERE id = ?1", [id.as_str()])?;
        let order = folder_ids(self.tx)?;
        self.renumber(&order)?;
        Ok(members)
    }

    /// Add a rule to `folder`. `NotFound` for an unknown folder or account,
    /// `Conflict` when the same kind, value and account already route
    /// somewhere or [`MAX_FOLDER_RULES`] exist.
    pub fn create_rule(&self, folder: &FolderId, rule: &NewFolderRule) -> Result<CreatedRule> {
        self.require(folder)?;
        let value = rule.value.as_str();
        if value.is_empty() || value.len() > 320 || value.chars().any(char::is_control) {
            return Err(StorageError::Validation("rule value"));
        }
        if rule.kind == FolderRuleKind::Topic && Topic::parse(value).is_none() {
            return Err(StorageError::Validation("rule value"));
        }
        if let Some(a) = &rule.account_id
            && !self.tx.accounts().exists(a)?
        {
            return Err(StorageError::NotFound("account"));
        }
        let c = self.tx.conn;
        let duplicate = c
            .prepare_cached(
                "SELECT 1 FROM folder_rules
                 WHERE kind = ?1 AND value = ?2 AND coalesce(account_id, '') = coalesce(?3, '')",
            )?
            .exists(params![
                rule.kind.as_str(),
                value,
                rule.account_id.as_ref().map(AccountId::as_str)
            ])?;
        if duplicate {
            return Err(StorageError::Conflict(
                "A rule for this value already exists.",
            ));
        }
        let total: i64 = c.query_row("SELECT count(*) FROM folder_rules", [], |r| r.get(0))?;
        if usize::try_from(total).unwrap_or(usize::MAX) >= MAX_FOLDER_RULES {
            return Err(StorageError::Conflict(
                "The limit of 1,000 rules is reached.",
            ));
        }
        let id: FolderRuleId = typed_id()?;
        c.execute(
            "INSERT INTO folder_rules (id, folder_id, kind, value, account_id, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                id.as_str(),
                folder.as_str(),
                rule.kind.as_str(),
                value,
                rule.account_id.as_ref().map(AccountId::as_str),
                self.tx.now
            ],
        )?;
        c.execute(
            "UPDATE folders SET updated_at = ?1 WHERE id = ?2",
            params![self.tx.now, folder.as_str()],
        )?;
        let filed = if rule.apply_to_existing {
            self.file_existing(folder, rule)?
        } else {
            Vec::new()
        };
        let stored = c
            .prepare_cached(&format!("{RULE_SELECT} WHERE id = ?1"))?
            .query_row([id.as_str()], rule_row)?;
        Ok(CreatedRule {
            rule: stored,
            filed,
        })
    }

    /// File existing inbox conversations with no folder row that hold an
    /// inbox-placed message matching `rule` (newest first, bounded).
    fn file_existing(
        &self,
        folder: &FolderId,
        rule: &NewFolderRule,
    ) -> Result<Vec<ConversationId>> {
        // Constant SQL selected by the rule kind; the value is bound.
        let matches = match rule.kind {
            FolderRuleKind::Sender => "m.from_address = :v",
            FolderRuleKind::Domain => {
                "(m.from_domain = :v OR (length(m.from_domain) > length(:v)
                   AND substr(m.from_domain, -(length(:v) + 1)) = '.' || :v))"
            }
            FolderRuleKind::Topic => "m.topic = :v",
        };
        let sql = format!(
            "SELECT c.id, c.account_id FROM conversations c
             WHERE c.n_inbox > 0 AND c.message_count > 0
               AND (:acct IS NULL OR c.account_id = :acct)
               AND NOT EXISTS (SELECT 1 FROM conversation_folders cf WHERE cf.conversation_id = c.id)
               AND EXISTS (SELECT 1 FROM messages m
                           WHERE m.conversation_id = c.id AND m.placement = 'inbox' AND {matches})
             ORDER BY c.last_message_at DESC, c.id DESC LIMIT :limit"
        );
        let limit = i64::try_from(MAX_APPLY_TO_EXISTING).unwrap_or(i64::MAX);
        let acct = rule.account_id.as_ref().map(AccountId::as_str);
        let found: Vec<(ConversationId, String)> = query_named(
            self.tx.conn,
            &sql,
            &[(":v", &rule.value), (":acct", &acct), (":limit", &limit)],
            |r| Ok((id_col(r, 0)?, r.get(1)?)),
        )?;
        for (conversation, account) in &found {
            execute_named(
                self.tx.conn,
                "INSERT INTO conversation_folders (conversation_id, account_id, folder_id, updated_at)
                 VALUES (:c, :a, :f, :now)",
                &[
                    (":c", &conversation.as_str()),
                    (":a", account),
                    (":f", &folder.as_str()),
                    (":now", &self.tx.now),
                ],
            )?;
        }
        Ok(found.into_iter().map(|(c, _)| c).collect())
    }

    /// Delete one rule of `folder`. Filed conversations stay where they
    /// are. `NotFound` when the folder has no such rule.
    pub fn delete_rule(&self, folder: &FolderId, rule: &FolderRuleId) -> Result<()> {
        let n = self.tx.conn.execute(
            "DELETE FROM folder_rules WHERE id = ?1 AND folder_id = ?2",
            params![rule.as_str(), folder.as_str()],
        )?;
        if n == 0 {
            return Err(StorageError::NotFound("rule"));
        }
        self.tx.conn.execute(
            "UPDATE folders SET updated_at = ?1 WHERE id = ?2",
            params![self.tx.now, folder.as_str()],
        )?;
        Ok(())
    }

    /// The owner files a conversation (`Some`) or takes it out of its
    /// folder (`None`, recorded as an opt-out).
    pub fn set_folder(
        &self,
        conversation: &ConversationId,
        folder: Option<&FolderId>,
        scope: Scope<'_>,
    ) -> Result<()> {
        let account = self
            .tx
            .conversations()
            .require_in_scope(conversation, scope)?;
        if let Some(f) = folder {
            self.require(f)?;
        }
        self.tx.conn.execute(
            "INSERT INTO conversation_folders (conversation_id, account_id, folder_id, updated_at)
             VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (conversation_id) DO UPDATE SET
               folder_id = excluded.folder_id, updated_at = excluded.updated_at",
            params![
                conversation.as_str(),
                account.as_str(),
                folder.map(FolderId::as_str),
                self.tx.now
            ],
        )?;
        Ok(())
    }

    /// Put back a previous state exactly (used by undo). A folder that no
    /// longer exists leaves the conversation in no folder.
    pub fn restore_membership(
        &self,
        conversation: &ConversationId,
        previous: Option<&Membership>,
    ) -> Result<()> {
        if self.tx.conversations().account_of(conversation)?.is_none() {
            return Ok(());
        }
        match previous {
            Some(Membership::Folder(f)) if self.exists(f)? => {
                self.set_folder(conversation, Some(f), None)
            }
            Some(Membership::OptedOut) => self.set_folder(conversation, None, None),
            _ => {
                self.tx.conn.execute(
                    "DELETE FROM conversation_folders WHERE conversation_id = ?1",
                    [conversation.as_str()],
                )?;
                Ok(())
            }
        }
    }

    /// Route a message the current sync batch just inserted. Files its
    /// conversation when the message is inbox-placed, the conversation has
    /// no folder row (no membership, no opt-out) and a rule matches (see
    /// the module docs for precedence). Returns where it was filed.
    pub fn route_new_message(&self, message: &MessageId) -> Result<Option<Routed>> {
        let c = self.tx.conn;
        let any_rule = c
            .prepare_cached("SELECT 1 FROM folder_rules LIMIT 1")?
            .exists([])?;
        if !any_rule {
            return Ok(None);
        }
        let row: Option<RouteRow> = c
            .prepare_cached(
                "SELECT account_id, conversation_id, placement, from_address, from_domain, topic
                 FROM messages WHERE id = ?1",
            )?
            .query_row([message.as_str()], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            })
            .optional()?;
        let Some((account, conversation, placement, address, domain, topic)) = row else {
            return Ok(None);
        };
        if placement != "inbox" {
            return Ok(None);
        }
        let has_row = c
            .prepare_cached("SELECT 1 FROM conversation_folders WHERE conversation_id = ?1")?
            .exists([conversation.as_str()])?;
        if has_row {
            return Ok(None);
        }
        let mut folder: Option<String> = None;
        if let Some(a) = &address {
            folder = c
                .prepare_cached(
                    "SELECT folder_id FROM folder_rules
                     WHERE kind = 'sender' AND value = ?1 AND (account_id = ?2 OR account_id IS NULL)
                     ORDER BY account_id IS NULL LIMIT 1",
                )?
                .query_row(params![a, account], |r| r.get(0))
                .optional()?;
        }
        if folder.is_none()
            && let Some(d) = &domain
        {
            let suffixes = util::to_json(&domain_suffixes(d))?;
            folder = c
                .prepare_cached(
                    "SELECT folder_id FROM folder_rules
                     WHERE kind = 'domain' AND value IN (SELECT value FROM json_each(?1))
                       AND (account_id = ?2 OR account_id IS NULL)
                     ORDER BY length(value) DESC, account_id IS NULL LIMIT 1",
                )?
                .query_row(params![suffixes, account], |r| r.get(0))
                .optional()?;
        }
        if folder.is_none()
            && let Some(t) = &topic
        {
            folder = c
                .prepare_cached(
                    "SELECT folder_id FROM folder_rules
                     WHERE kind = 'topic' AND value = ?1 AND (account_id = ?2 OR account_id IS NULL)
                     ORDER BY account_id IS NULL LIMIT 1",
                )?
                .query_row(params![t, account], |r| r.get(0))
                .optional()?;
        }
        let Some(folder) = folder else {
            return Ok(None);
        };
        c.execute(
            "INSERT INTO conversation_folders (conversation_id, account_id, folder_id, updated_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![conversation, account, folder, self.tx.now],
        )?;
        let skip_inbox = c
            .prepare_cached("SELECT skip_inbox FROM folders WHERE id = ?1")?
            .query_row([folder.as_str()], |r| r.get::<_, i64>(0))?
            == 1;
        Ok(Some(Routed {
            conversation_id: ConversationId::new(conversation)
                .map_err(|_| StorageError::Validation("stored id"))?,
            folder_id: FolderId::new(folder).map_err(|_| StorageError::Validation("stored id"))?,
            skip_inbox,
        }))
    }
}

/// Account, conversation, placement, From address, From domain, topic.
type RouteRow = (
    String,
    String,
    String,
    Option<String>,
    Option<String>,
    Option<String>,
);

/// Merge support: `keep` keeps a folder membership if it has one,
/// otherwise takes `other`'s; failing both, an opt-out of either survives.
pub(crate) fn merge_membership(tx: &Tx<'_>, keep: &str, other: &str) -> Result<()> {
    let state = |id: &str| -> Result<Option<Option<String>>> {
        Ok(tx
            .conn
            .prepare_cached(
                "SELECT folder_id FROM conversation_folders WHERE conversation_id = ?1",
            )?
            .query_row([id], |r| r.get::<_, Option<String>>(0))
            .optional()?)
    };
    let k = state(keep)?;
    let o = state(other)?;
    let take_other = match (&k, &o) {
        (Some(Some(_)), _) | (_, None) | (Some(None), Some(None)) => false,
        (_, Some(_)) => true,
    };
    if take_other && let Some(folder) = o {
        tx.conn.execute(
            "INSERT INTO conversation_folders (conversation_id, account_id, folder_id, updated_at)
             SELECT ?1, account_id, ?2, updated_at FROM conversation_folders WHERE conversation_id = ?3
             ON CONFLICT (conversation_id) DO UPDATE SET
               folder_id = excluded.folder_id, updated_at = excluded.updated_at",
            params![keep, folder, other],
        )?;
    }
    tx.conn.execute(
        "DELETE FROM conversation_folders WHERE conversation_id = ?1",
        [other],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suffixes_run_from_longest() {
        assert_eq!(
            domain_suffixes("a.b.example.com"),
            ["a.b.example.com", "b.example.com", "example.com", "com"]
        );
        assert_eq!(domain_suffixes("example"), ["example"]);
        assert_eq!(domain_suffixes(""), Vec::<&str>::new());
        let long = vec!["x"; 400].join(".");
        assert_eq!(domain_suffixes(&long).len(), MAX_DOMAIN_LABELS);
    }

    #[test]
    fn sender_values_are_lowercased() {
        assert_eq!(
            sender_values("  News@Shop.Example.COM. "),
            Some((
                "news@shop.example.com".to_owned(),
                Some("shop.example.com".to_owned())
            ))
        );
        assert_eq!(sender_values("   "), None);
        assert_eq!(
            sender_values("no-at-sign"),
            Some(("no-at-sign".to_owned(), None))
        );
        assert_eq!(sender_values(&"a".repeat(321)), None);
    }
}
