//! Conversations: unified views, mailbox lists, counts, denormalized
//! aggregates, threading lookups, merges and app-only metadata (pin, priority).
//!
//! # Views
//!
//! "Snoozed" means an active snooze whose wake time is in the future: an
//! overdue snooze stops hiding the conversation even before the waker runs.
//!
//! | View | Definition |
//! | --- | --- |
//! | `inbox` | has an inbox-placed message, is not snoozed and is not in a `skip_inbox` folder |
//! | `unread` | `inbox` and unread count > 0 |
//! | `priority` | `inbox` and priority `high` |
//! | `pinned` | pinned and not only in trash/junk |
//! | `snoozed` | snoozed |
//! | `done` | has an archive-placed message, none in the inbox, not snoozed |
//! | `sent` / `drafts` / `trash` / `junk` | has a message with that placement |
//! | `all` | has a message outside trash and junk |
//! | `scheduled` | always an empty page: serve it from the outbox |
//! | folder (`folder_id`) | in the app-only folder, not snoozed, not only in trash/junk (ADR 0025) |
//!
//! Keyset pagination only, on `(last_message_at DESC, id DESC)`.

use std::collections::{BTreeMap, HashMap};

use offtray_contracts::api::{
    ConversationListQuery, ConversationPage, ListSelector, ViewCounts, ViewId,
};
use offtray_contracts::domain::{
    ConversationDetail, ConversationSummary, EmailAddress, MailboxRole, Priority,
};
use offtray_contracts::ids::{AccountId, ConversationId, FolderId, MailboxId};
use rusqlite::{OptionalExtension, Row, params};

use super::{Keyset, Scope, clamp_limit, folders, in_scope, messages, query_named, repo};
use crate::error::{Result, StorageError};
use crate::tx::{Rx, Tx};
use crate::util::{self, enum_parse, enum_str, id_col, opt_bool, typed_id};

repo!(
    /// Conversations, views and counts.
    Conversations,
    ConversationsMut
);

/// Joins of the app-only metadata every view predicate may use (aliases
/// `cm`, `s`, `cf`, `f`).
const META_JOINS: &str = "
LEFT JOIN conversation_meta cm ON cm.conversation_id = c.id
LEFT JOIN snoozes s ON s.conversation_id = c.id AND s.state = 'active'
LEFT JOIN conversation_folders cf ON cf.conversation_id = c.id
LEFT JOIN folders f ON f.id = cf.folder_id";

/// Columns every summary query selects (aliases `c`, `cm`, `s`, `cf`, `f`).
pub(crate) const SUMMARY_SELECT: &str = "
SELECT c.id, c.account_id, c.subject, c.snippet, c.participants_json, c.last_message_at,
       c.message_count, c.unread_count, c.draft_count, c.has_attachments, c.starred,
       coalesce(cm.pinned, 0) AS pinned, coalesce(cm.priority, 'normal') AS priority,
       s.wake_at AS snooze_wake_at, cf.folder_id
FROM conversations c
LEFT JOIN conversation_meta cm ON cm.conversation_id = c.id
LEFT JOIN snoozes s ON s.conversation_id = c.id AND s.state = 'active'
LEFT JOIN conversation_folders cf ON cf.conversation_id = c.id
LEFT JOIN folders f ON f.id = cf.folder_id";

/// One row of [`SUMMARY_SELECT`].
pub(crate) struct SummaryRow {
    id: ConversationId,
    account_id: AccountId,
    subject: String,
    snippet: String,
    participants_json: String,
    pub(crate) last_message_at: i64,
    message_count: i64,
    unread_count: i64,
    draft_count: i64,
    has_attachments: bool,
    starred: bool,
    pinned: bool,
    priority: Priority,
    snooze_wake_at: Option<i64>,
    folder_id: Option<FolderId>,
}

impl SummaryRow {
    pub(crate) fn id(&self) -> &str {
        self.id.as_str()
    }
}

pub(crate) fn summary_row(r: &Row<'_>) -> rusqlite::Result<SummaryRow> {
    Ok(SummaryRow {
        id: id_col(r, 0)?,
        account_id: id_col(r, 1)?,
        subject: r.get(2)?,
        snippet: r.get(3)?,
        participants_json: r.get(4)?,
        last_message_at: r.get(5)?,
        message_count: r.get(6)?,
        unread_count: r.get(7)?,
        draft_count: r.get(8)?,
        has_attachments: r.get::<_, i64>(9)? == 1,
        starred: r.get::<_, i64>(10)? == 1,
        pinned: r.get::<_, i64>(11)? == 1,
        priority: util::enum_col(r, 12)?,
        snooze_wake_at: r.get(13)?,
        folder_id: crate::util::opt_id_col(r, 14)?,
    })
}

/// Build summaries for a page of rows (two extra queries for the page).
pub(crate) fn build_summaries(
    rx: &Rx<'_>,
    rows: Vec<SummaryRow>,
) -> Result<Vec<ConversationSummary>> {
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<&str> = rows.iter().map(SummaryRow::id).collect();
    let ids_json = util::to_json(&ids)?;
    let mut locations: HashMap<String, (Vec<MailboxRole>, Vec<MailboxId>)> = HashMap::new();
    {
        let mut stmt = rx.conn.prepare_cached(
            "SELECT DISTINCT m.conversation_id, mm.mailbox_id, mb.role, mb.name
             FROM messages m
             JOIN message_mailboxes mm ON mm.message_id = m.id
             JOIN mailboxes mb ON mb.id = mm.mailbox_id
             WHERE m.conversation_id IN (SELECT value FROM json_each(?1))
             ORDER BY mb.name, mm.mailbox_id",
        )?;
        let it = stmt.query_map([&ids_json], |r| {
            Ok((
                r.get::<_, String>(0)?,
                id_col::<MailboxId>(r, 1)?,
                r.get::<_, Option<String>>(2)?,
            ))
        })?;
        for row in it {
            let (cid, mid, role) = row?;
            let e = locations.entry(cid).or_default();
            if let Some(role) = role.as_deref().and_then(enum_parse::<MailboxRole>)
                && !e.0.contains(&role)
            {
                e.0.push(role);
            }
            if !e.1.contains(&mid) {
                e.1.push(mid);
            }
        }
    }
    let mut status: HashMap<String, (bool, bool)> = HashMap::new();
    {
        let mut stmt = rx.conn.prepare_cached(
            "SELECT pmc.conversation_id,
                    max(pm.status IN ('queued','in_flight')),
                    max(pm.status = 'failed')
             FROM pending_mutation_conversations pmc
             JOIN pending_mutations pm ON pm.id = pmc.mutation_id
             WHERE pmc.conversation_id IN (SELECT value FROM json_each(?1))
             GROUP BY pmc.conversation_id",
        )?;
        let it = stmt.query_map([&ids_json], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? == 1,
                r.get::<_, i64>(2)? == 1,
            ))
        })?;
        for row in it {
            let (cid, p, f) = row?;
            status.insert(cid, (p, f));
        }
    }
    let now = rx.now;
    Ok(rows
        .into_iter()
        .map(|r| {
            let (mut roles, mailbox_ids) = locations.remove(r.id.as_str()).unwrap_or_default();
            roles.sort_by_key(enum_str);
            let (pending, failed) = status.get(r.id.as_str()).copied().unwrap_or((false, false));
            ConversationSummary {
                participants: util::from_json_or(Some(&r.participants_json), Vec::new()),
                last_message_at: util::instant(r.last_message_at),
                message_count: util::count(r.message_count),
                unread_count: util::count(r.unread_count),
                draft_count: util::count(r.draft_count),
                has_attachments: r.has_attachments,
                starred: r.starred,
                pinned: r.pinned,
                priority: r.priority,
                snoozed_until: r.snooze_wake_at.filter(|w| *w > now).map(util::instant),
                folder_id: r.folder_id,
                roles,
                mailbox_ids,
                pending,
                failed,
                id: r.id,
                account_id: r.account_id,
                subject: r.subject,
                snippet: r.snippet,
            }
        })
        .collect())
}

/* ------------------------------------------------------------------ views */

const NOT_SNOOZED: &str = "(s.wake_at IS NULL OR s.wake_at <= :now)";

/// Not in an app-only folder that keeps its conversations out of the
/// Inbox, Unread and Priority views (ADR 0025).
const NOT_SKIPPED: &str = "coalesce(f.skip_inbox, 0) = 0";
const PINNED: &str = "cm.pinned = 1 AND c.message_count > c.n_trash + c.n_junk";
const SNOOZED: &str = "s.wake_at > :now";

fn priority_sql() -> String {
    format!("c.n_inbox > 0 AND {NOT_SNOOZED} AND {NOT_SKIPPED} AND cm.priority = 'high'")
}

/// View predicate. Constant SQL selected by the `ViewId` enum, never built
/// from input. `c.n_inbox > 0` appears literally so the partial inbox
/// indexes apply.
fn view_sql(view: ViewId) -> Option<String> {
    Some(match view {
        ViewId::Inbox => format!("c.n_inbox > 0 AND {NOT_SNOOZED} AND {NOT_SKIPPED}"),
        ViewId::Unread => {
            format!("c.n_inbox > 0 AND {NOT_SNOOZED} AND {NOT_SKIPPED} AND c.unread_count > 0")
        }
        ViewId::Priority => priority_sql(),
        ViewId::Pinned => PINNED.to_owned(),
        ViewId::Snoozed => SNOOZED.to_owned(),
        ViewId::Done => format!("c.n_archive > 0 AND c.n_inbox = 0 AND {NOT_SNOOZED}"),
        ViewId::Drafts => "c.n_drafts > 0".to_owned(),
        ViewId::Sent => "c.n_sent > 0".to_owned(),
        ViewId::Junk => "c.n_junk > 0".to_owned(),
        ViewId::Trash => "c.n_trash > 0".to_owned(),
        ViewId::All => "c.message_count > c.n_trash + c.n_junk".to_owned(),
        ViewId::Scheduled => return None,
    })
}

const MAILBOX_SQL: &str = "c.id IN (SELECT m.conversation_id FROM message_mailboxes mm
  JOIN messages m ON m.id = mm.message_id WHERE mm.mailbox_id = :mailbox)";

const FILTER_SQL: &str = "c.message_count > 0
  AND (:unread IS NULL OR (c.unread_count > 0) = :unread)
  AND (:starred IS NULL OR c.starred = :starred)
  AND (:has_att IS NULL OR c.has_attachments = :has_att)
  AND (:priority IS NULL OR coalesce(cm.priority, 'normal') = :priority)
  AND (:after IS NULL OR c.last_message_at >= :after)
  AND (:before IS NULL OR c.last_message_at < :before)
  AND (c.last_message_at, c.id) < (:cur_t, :cur_id)";

const ORDER_SQL: &str = "ORDER BY c.last_message_at DESC, c.id DESC LIMIT :limit";

/// Views whose unread count is reported in `ViewCounts.unified`.
const COUNTED: [ViewId; 10] = [
    ViewId::Inbox,
    ViewId::Priority,
    ViewId::Pinned,
    ViewId::Snoozed,
    ViewId::Done,
    ViewId::Drafts,
    ViewId::Sent,
    ViewId::Junk,
    ViewId::Trash,
    ViewId::All,
];

pub(crate) fn page_from_rows(
    rx: &Rx<'_>,
    mut rows: Vec<SummaryRow>,
    limit: i64,
) -> Result<ConversationPage> {
    let limit = usize::try_from(limit).unwrap_or(50);
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next_cursor = match (more, rows.last()) {
        (true, Some(last)) => Some(
            Keyset {
                t: last.last_message_at,
                id: last.id.as_str().to_owned(),
            }
            .encode()?,
        ),
        _ => None,
    };
    Ok(ConversationPage {
        items: build_summaries(rx, rows)?,
        next_cursor,
    })
}

impl Conversations<'_> {
    /// One page of a unified view, a mailbox or an app-only folder
    /// (exactly one of `query.view` / `query.mailbox_id` /
    /// `query.folder_id`). `scheduled` returns an empty page; an unknown
    /// folder is `NotFound`.
    pub fn list(&self, query: &ConversationListQuery) -> Result<ConversationPage> {
        let selector = query.selector().ok_or(StorageError::Validation(
            "exactly one of view, mailboxId or folderId is required",
        ))?;
        let pred = match selector {
            ListSelector::View(v) => match view_sql(v) {
                Some(p) => p,
                None => {
                    return Ok(ConversationPage {
                        items: Vec::new(),
                        next_cursor: None,
                    });
                }
            },
            ListSelector::Mailbox(mb) => {
                let owner: Option<String> = self
                    .rx
                    .conn
                    .prepare_cached("SELECT account_id FROM mailboxes WHERE id = ?1")?
                    .query_row([mb.as_str()], |r| r.get(0))
                    .optional()?;
                match owner {
                    Some(a) if in_scope(query.account_id.as_ref(), &a) => MAILBOX_SQL.to_owned(),
                    _ => return Err(StorageError::NotFound("mailbox")),
                }
            }
            ListSelector::Folder(folder) => {
                if !self.rx.folders().exists(folder)? {
                    return Err(StorageError::NotFound("folder"));
                }
                folders::FOLDER_VIEW_SQL.to_owned()
            }
        };
        let acct = if query.account_id.is_some() {
            "AND c.account_id = :acct"
        } else {
            ""
        };
        let sql = format!("{SUMMARY_SELECT} WHERE {pred} {acct} AND {FILTER_SQL} {ORDER_SQL}");
        let cur = Keyset::decode(query.cursor.as_ref())?;
        let limit = clamp_limit(query.limit, 200);
        let fetch = limit + 1;
        let mailbox = match selector {
            ListSelector::Mailbox(m) => Some(m.as_str()),
            ListSelector::View(_) | ListSelector::Folder(_) => None,
        };
        let folder = match selector {
            ListSelector::Folder(f) => Some(f.as_str()),
            ListSelector::View(_) | ListSelector::Mailbox(_) => None,
        };
        let priority = query.priority.map(|p| enum_str(&p));
        let after = query.after.map(offtray_contracts::Instant::as_millis);
        let before = query.before.map(offtray_contracts::Instant::as_millis);
        let acct_id = query.account_id.as_ref().map(AccountId::as_str);
        let rows = query_named(
            self.rx.conn,
            &sql,
            &[
                (":now", &self.rx.now),
                (":mailbox", &mailbox),
                (":folder", &folder),
                (":acct", &acct_id),
                (":unread", &opt_bool(query.unread)),
                (":starred", &opt_bool(query.starred)),
                (":has_att", &opt_bool(query.has_attachment)),
                (":priority", &priority),
                (":after", &after),
                (":before", &before),
                (":cur_t", &cur.t),
                (":cur_id", &cur.id),
                (":limit", &fetch),
            ],
            summary_row,
        )?;
        page_from_rows(self.rx, rows, limit)
    }

    /// `unified[view]`: conversations with unread mail in each view (`unread`
    /// equals `inbox`; `scheduled` is the number of outbox items not yet
    /// handed to the provider). `accounts[id]`: unread inbox conversations
    /// per account, every account listed. `totals`: item counts for
    /// `drafts` (drafts-view conversations, whose provider drafts Offtray
    /// does not hold, plus every local draft not queued for sending),
    /// `snoozed`, `pinned` and `scheduled`.
    pub fn counts(&self) -> Result<ViewCounts> {
        // Only app metadata can change a conversation's contribution to
        // the placement counters. UNION handles overlapping reasons once.
        // Drive the joins from these ids, even when the unread index is large.
        let sql = format!(
            "WITH affected(id) AS (
                SELECT conversation_id FROM conversation_meta WHERE pinned = 1
                UNION SELECT conversation_id FROM conversation_meta WHERE priority = 'high'
                UNION SELECT conversation_id FROM snoozes WHERE state = 'active' AND wake_at > :now
                UNION SELECT cf.conversation_id FROM folders f
                      CROSS JOIN conversation_folders cf ON cf.folder_id = f.id WHERE f.skip_inbox = 1
             ), adjustments AS (
                SELECT c.account_id,
                       sum(c.n_inbox > 0 AND NOT ({NOT_SNOOZED} AND {NOT_SKIPPED})) AS hidden_inbox,
                       sum({priority}) AS priority, sum({PINNED}) AS pinned,
                       sum({SNOOZED}) AS snoozed,
                       sum(c.n_archive > 0 AND c.n_inbox = 0 AND NOT {NOT_SNOOZED}) AS hidden_done
                FROM affected a CROSS JOIN conversations c ON c.id = a.id {META_JOINS}
                WHERE c.unread_count > 0 AND c.message_count > 0
                GROUP BY c.account_id
             )
             SELECT b.account_id, b.inbox - coalesce(x.hidden_inbox, 0),
                    coalesce(x.priority, 0), coalesce(x.pinned, 0), coalesce(x.snoozed, 0),
                    b.done - coalesce(x.hidden_done, 0), b.drafts, b.sent, b.junk, b.trash, b.all_mail
             FROM account_stats b LEFT JOIN adjustments x ON x.account_id = b.account_id",
            priority = priority_sql(),
        );
        let rows = query_named(self.rx.conn, &sql, &[(":now", &self.rx.now)], |r| {
            let acct: String = r.get(0)?;
            let mut vals = Vec::with_capacity(COUNTED.len());
            for i in 0..COUNTED.len() {
                vals.push(r.get::<_, i64>(i + 1)?);
            }
            Ok((acct, vals))
        })?;
        let mut unified: BTreeMap<ViewId, u64> = COUNTED.iter().map(|v| (*v, 0)).collect();
        let mut accounts: BTreeMap<String, u64> = BTreeMap::new();
        for (acct, vals) in rows {
            for (v, n) in COUNTED.iter().zip(&vals) {
                *unified.entry(*v).or_default() += util::count(*n);
            }
            accounts.insert(acct, util::count(vals.first().copied().unwrap_or(0)));
        }
        let inbox = unified.get(&ViewId::Inbox).copied().unwrap_or(0);
        unified.insert(ViewId::Unread, inbox);
        let scheduled: i64 = self.rx.conn.query_row(
            "SELECT count(*) FROM send_jobs WHERE status IN ('undo_window','scheduled')",
            [],
            |r| r.get(0),
        )?;
        unified.insert(ViewId::Scheduled, util::count(scheduled));

        // Item totals, each driven by a small table or a partial index.
        let one = |sql: &str| -> Result<u64> {
            let n = query_named(self.rx.conn, sql, &[(":now", &self.rx.now)], |r| {
                r.get::<_, i64>(0)
            })?;
            Ok(util::count(n.first().copied().unwrap_or(0)))
        };
        let drafts_view = one(
            "SELECT count(*) FROM conversations c INDEXED BY conversations_drafts
             WHERE c.n_drafts > 0 AND c.message_count > 0",
        )?;
        let local_drafts = one("SELECT count(*) FROM drafts WHERE send_job_id IS NULL")?;
        let snoozed = one(
            "SELECT count(*) FROM snoozes s JOIN conversations c ON c.id = s.conversation_id
             WHERE s.state = 'active' AND s.wake_at > :now AND c.message_count > 0",
        )?;
        let pinned = one(
            "SELECT count(*) FROM conversation_meta cm JOIN conversations c ON c.id = cm.conversation_id
             WHERE cm.pinned = 1 AND c.message_count > 0 AND c.message_count > c.n_trash + c.n_junk",
        )?;
        let mut totals = BTreeMap::new();
        totals.insert(ViewId::Drafts, drafts_view + local_drafts);
        totals.insert(ViewId::Snoozed, snoozed);
        totals.insert(ViewId::Pinned, pinned);
        totals.insert(ViewId::Scheduled, util::count(scheduled));
        // Unread conversations of each folder view; every folder listed.
        let per_folder = folders::folder_counts(self.rx)?;
        let folders: BTreeMap<String, u64> = folders::folder_ids(self.rx)?
            .into_iter()
            .map(|id| {
                let unread = per_folder.get(&id).map_or(0, |c| c.1);
                (id, unread)
            })
            .collect();
        Ok(ViewCounts {
            unified,
            accounts,
            totals,
            folders,
        })
    }

    pub fn get(
        &self,
        id: &ConversationId,
        scope: Scope<'_>,
    ) -> Result<Option<ConversationSummary>> {
        let row = self
            .rx
            .conn
            .prepare_cached(&format!("{SUMMARY_SELECT} WHERE c.id = ?1"))?
            .query_row([id.as_str()], summary_row)
            .optional()?;
        let Some(row) =
            row.filter(|r| r.message_count > 0 && in_scope(scope, r.account_id.as_str()))
        else {
            return Ok(None);
        };
        Ok(build_summaries(self.rx, vec![row])?.into_iter().next())
    }

    /// The conversation with its messages, oldest first.
    pub fn detail(
        &self,
        id: &ConversationId,
        scope: Scope<'_>,
    ) -> Result<Option<ConversationDetail>> {
        let Some(conversation) = self.get(id, scope)? else {
            return Ok(None);
        };
        let messages = messages::summaries_of_conversation(self.rx, id.as_str())?;
        Ok(Some(ConversationDetail {
            conversation,
            messages,
        }))
    }

    pub fn find_by_thread_key(
        &self,
        account: &AccountId,
        thread_key: &str,
    ) -> Result<Option<ConversationId>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(
                "SELECT id FROM conversations WHERE account_id = ?1 AND provider_thread_key = ?2",
            )?
            .query_row([account.as_str(), thread_key], |r| id_col(r, 0))
            .optional()?)
    }

    /// Conversations of `account` holding a message whose RFC Message-ID is
    /// in `rfc_ids`, or whose In-Reply-To or References contain one of them,
    /// or that kept a tombstone for one of them. Oldest conversation first.
    /// For header threading pass the new message's Message-ID, In-Reply-To
    /// and References.
    pub fn find_by_message_ids(
        &self,
        account: &AccountId,
        rfc_ids: &[&str],
    ) -> Result<Vec<ConversationId>> {
        let mut ids: Vec<&str> = rfc_ids.iter().copied().filter(|s| !s.is_empty()).collect();
        ids.sort_unstable();
        ids.dedup();
        ids.truncate(500);
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let json = util::to_json(&ids)?;
        query_named(
            self.rx.conn,
            "SELECT c.id FROM conversations c WHERE c.account_id = :a AND c.id IN (
               SELECT conversation_id FROM messages
                 WHERE account_id = :a AND rfc_message_id IN (SELECT value FROM json_each(:ids))
               UNION SELECT m.conversation_id FROM message_refs r JOIN messages m ON m.pk = r.message_pk
                 WHERE r.account_id = :a AND r.rfc_id IN (SELECT value FROM json_each(:ids))
               UNION SELECT conversation_id FROM message_tombstones
                 WHERE account_id = :a AND rfc_message_id IN (SELECT value FROM json_each(:ids)))
             ORDER BY c.created_at, c.id",
            &[(":a", &account.as_str()), (":ids", &json)],
            |r| id_col(r, 0),
        )
    }

    /// Account that owns a conversation.
    pub fn account_of(&self, id: &ConversationId) -> Result<Option<AccountId>> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT account_id FROM conversations WHERE id = ?1")?
            .query_row([id.as_str()], |r| id_col(r, 0))
            .optional()?)
    }

    /// `NotFound` unless the conversation exists in the scope. Returns its account.
    pub fn require_in_scope(&self, id: &ConversationId, scope: Scope<'_>) -> Result<AccountId> {
        match self.account_of(id)? {
            Some(a) if in_scope(scope, a.as_str()) => Ok(a),
            _ => Err(StorageError::NotFound("conversation")),
        }
    }

    fn meta(&self, id: &str) -> Result<Option<(bool, Priority)>> {
        Ok(self
            .rx
            .conn
            .prepare_cached(
                "SELECT pinned, priority FROM conversation_meta WHERE conversation_id = ?1",
            )?
            .query_row([id], |r| {
                Ok((r.get::<_, i64>(0)? == 1, util::enum_col(r, 1)?))
            })
            .optional()?)
    }
}

impl ConversationsMut<'_> {
    pub fn create(&self, account: &AccountId, thread_key: Option<&str>) -> Result<ConversationId> {
        create(self.tx, account, thread_key)
    }

    /// Merge `others` into `keep` (all must belong to `account`). Messages,
    /// drafts, tombstones, pending-mutation links, pins, priority, snoozes
    /// and folder membership move to `keep`; the merged conversations are
    /// deleted.
    pub fn merge(
        &self,
        account: &AccountId,
        keep: &ConversationId,
        others: &[ConversationId],
    ) -> Result<()> {
        merge(self.tx, account, keep, others)
    }

    /// App-only pin.
    pub fn set_pinned(&self, id: &ConversationId, pinned: bool, scope: Scope<'_>) -> Result<()> {
        let acct = self.require_in_scope(id, scope)?;
        upsert_meta(self.tx, id.as_str(), acct.as_str(), Some(pinned), None)?;
        self.tx.mark_dirty(id.as_str());
        Ok(())
    }

    /// App-only priority.
    pub fn set_priority(
        &self,
        id: &ConversationId,
        priority: Priority,
        scope: Scope<'_>,
    ) -> Result<()> {
        let acct = self.require_in_scope(id, scope)?;
        upsert_meta(self.tx, id.as_str(), acct.as_str(), None, Some(priority))?;
        self.tx.mark_dirty(id.as_str());
        Ok(())
    }
}

pub(crate) fn create(
    tx: &Tx<'_>,
    account: &AccountId,
    thread_key: Option<&str>,
) -> Result<ConversationId> {
    let id: ConversationId = typed_id()?;
    tx.conn.execute(
        "INSERT INTO conversations (id, account_id, provider_thread_key, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?4)",
        params![id.as_str(), account.as_str(), thread_key, tx.now],
    )?;
    Ok(id)
}

fn upsert_meta(
    tx: &Tx<'_>,
    id: &str,
    account: &str,
    pinned: Option<bool>,
    priority: Option<Priority>,
) -> Result<()> {
    let cur = tx.conversations().meta(id)?;
    let pinned = pinned.unwrap_or(cur.is_some_and(|c| c.0));
    let priority = priority.or(cur.map(|c| c.1)).unwrap_or(Priority::Normal);
    tx.conn.execute(
        "INSERT INTO conversation_meta (conversation_id, account_id, pinned, priority, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT (conversation_id) DO UPDATE SET
           pinned = excluded.pinned, priority = excluded.priority, updated_at = excluded.updated_at",
        params![id, account, util::bool_int(pinned), enum_str(&priority), tx.now],
    )?;
    Ok(())
}

pub(crate) fn merge(
    tx: &Tx<'_>,
    account: &AccountId,
    keep: &ConversationId,
    others: &[ConversationId],
) -> Result<()> {
    let convs = tx.conversations();
    convs.require_in_scope(keep, Some(account))?;
    let thread_of = |id: &str| -> Result<Option<String>> {
        Ok(tx
            .conn
            .prepare_cached("SELECT provider_thread_key FROM conversations WHERE id = ?1")?
            .query_row([id], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten())
    };
    let c = tx.conn;
    for other in others {
        if other == keep {
            continue;
        }
        convs.require_in_scope(other, Some(account))?;
        let keep_thread = thread_of(keep.as_str())?;
        let other_thread = thread_of(other.as_str())?;
        let (k, o) = (keep.as_str(), other.as_str());
        c.execute(
            "UPDATE messages SET conversation_id = ?1 WHERE conversation_id = ?2",
            [k, o],
        )?;
        c.execute(
            "UPDATE drafts SET conversation_id = ?1 WHERE conversation_id = ?2",
            [k, o],
        )?;
        c.execute(
            "UPDATE message_tombstones SET conversation_id = ?1 WHERE conversation_id = ?2",
            [k, o],
        )?;
        c.execute(
            "INSERT OR IGNORE INTO pending_mutation_conversations (mutation_id, conversation_id)
             SELECT mutation_id, ?1 FROM pending_mutation_conversations WHERE conversation_id = ?2",
            [k, o],
        )?;
        // App metadata: pinned if either was; `high` wins, then keep's own
        // non-normal priority, then the other's.
        let km = convs.meta(k)?;
        if let Some((o_pinned, o_prio)) = convs.meta(o)? {
            let k_prio = km.map_or(Priority::Normal, |m| m.1);
            let priority = if k_prio == Priority::High || o_prio == Priority::High {
                Priority::High
            } else if k_prio != Priority::Normal {
                k_prio
            } else {
                o_prio
            };
            upsert_meta(
                tx,
                k,
                account.as_str(),
                Some(km.is_some_and(|m| m.0) || o_pinned),
                Some(priority),
            )?;
        }
        let keep_snoozed = c
            .prepare_cached(
                "SELECT 1 FROM snoozes WHERE conversation_id = ?1 AND state = 'active'",
            )?
            .exists([k])?;
        if keep_snoozed {
            c.execute(
                "UPDATE snoozes SET state = 'cancelled', updated_at = ?1
                 WHERE conversation_id = ?2 AND state = 'active'",
                params![tx.now, o],
            )?;
        }
        c.execute(
            "UPDATE snoozes SET conversation_id = ?1 WHERE conversation_id = ?2",
            [k, o],
        )?;
        folders::merge_membership(tx, k, o)?;
        c.execute("DELETE FROM conversations WHERE id = ?1", [o])?;
        if keep_thread.is_none()
            && let Some(t) = other_thread
        {
            c.execute(
                "UPDATE conversations SET provider_thread_key = ?1 WHERE id = ?2",
                params![t, k],
            )?;
        }
    }
    tx.mark_dirty(keep.as_str());
    Ok(())
}

/* ------------------------------------------------------------- aggregates */

/// SQL condition over a message row `m` in Drafts: the provider draft is a
/// copy of a local draft (by key, by the token of its Message-ID, ADR 0023)
/// or is queued for deletion. Such a copy is not counted as a separate
/// draft; the local draft is.
pub(crate) const DRAFT_COPY_HELD_LOCALLY: &str = "(EXISTS (SELECT 1 FROM drafts d
   WHERE d.account_id = m.account_id
     AND (d.provider_linked_key = m.provider_key OR d.provider_draft_key = m.provider_key
          OR (d.provider_token IS NOT NULL AND m.rfc_message_id IS NOT NULL
              AND m.rfc_message_id >= '<' || d.provider_token || '.'
              AND m.rfc_message_id < '<' || d.provider_token || '/')))
 OR EXISTS (SELECT 1 FROM draft_provider_deletes x
   WHERE x.account_id = m.account_id AND x.provider_key = m.provider_key))";

fn has_app_local_data(tx: &Tx<'_>, id: &str) -> Result<bool> {
    Ok(tx
        .conn
        .prepare_cached(
            "SELECT
               EXISTS (SELECT 1 FROM conversation_meta WHERE conversation_id = ?1
                       AND (pinned = 1 OR priority <> 'normal'))
               OR EXISTS (SELECT 1 FROM snoozes WHERE conversation_id = ?1 AND state = 'active')
               OR EXISTS (SELECT 1 FROM drafts WHERE conversation_id = ?1)
               OR EXISTS (SELECT 1 FROM pending_mutation_conversations pmc
                          JOIN pending_mutations pm ON pm.id = pmc.mutation_id
                          WHERE pmc.conversation_id = ?1 AND pm.status <> 'applied')",
        )?
        .query_row([id], |r| r.get::<_, i64>(0))?
        == 1)
}

/// Recompute denormalized aggregates of `ids`. Conversations that became
/// empty are deleted unless they hold app-local data.
#[allow(clippy::too_many_lines)] // one linear pass; splitting it obscures the aggregate rules
pub(crate) fn recompute(tx: &Tx<'_>, ids: &[String]) -> Result<()> {
    struct Agg {
        id: String,
        copy_of: Option<String>,
        unread: i64,
        starred: i64,
        has_att: i64,
        placement: String,
        received_at: i64,
        from_json: Option<String>,
        subject: String,
        snippet: String,
    }
    let c = tx.conn;
    for id in ids {
        let exists = c
            .prepare_cached("SELECT 1 FROM conversations WHERE id = ?1")?
            .exists([id.as_str()])?;
        if !exists {
            continue;
        }
        let rows: Vec<Agg> = {
            let mut stmt = c.prepare_cached(&format!(
                "SELECT unread, starred, has_attachments,
                        CASE WHEN placement = 'drafts' AND {DRAFT_COPY_HELD_LOCALLY}
                             THEN 'held_draft' ELSE placement END,
                        received_at, from_json, subject, snippet, id, copy_of
                 FROM messages m WHERE conversation_id = ?1 ORDER BY received_at, pk"
            ))?;
            let it = stmt.query_map([id.as_str()], |r| {
                Ok(Agg {
                    unread: r.get(0)?,
                    starred: r.get(1)?,
                    has_att: r.get(2)?,
                    placement: r.get(3)?,
                    received_at: r.get(4)?,
                    from_json: r.get(5)?,
                    subject: r.get(6)?,
                    snippet: r.get(7)?,
                    id: r.get(8)?,
                    copy_of: r.get(9)?,
                })
            })?;
            it.collect::<rusqlite::Result<_>>()?
        };
        if rows.is_empty() && !has_app_local_data(tx, id)? {
            c.execute("DELETE FROM conversations WHERE id = ?1", [id.as_str()])?;
            continue;
        }
        let mut n = [0i64; 7]; // inbox archive sent drafts trash junk held-draft
        let (mut starred, mut has_att, mut last) = (0i64, 0i64, i64::MIN);
        // One logical message per folder-copy group (see `messages.copy_of`).
        let present: std::collections::HashSet<&str> = rows.iter().map(|r| r.id.as_str()).collect();
        let mut logical: HashMap<&str, bool> = HashMap::new();
        let mut subject = String::new();
        let mut participants: Vec<(String, EmailAddress)> = Vec::new();
        for r in &rows {
            let slot = match r.placement.as_str() {
                "inbox" => 0,
                "archive" => 1,
                "sent" => 2,
                "drafts" => 3,
                // A provider draft Offtray holds as a local draft: counted
                // once, through the local draft (`local_drafts` below).
                "held_draft" => 6,
                "trash" => 4,
                _ => 5,
            };
            n[slot] += 1;
            let group = match r.copy_of.as_deref() {
                Some(p) if present.contains(p) => p,
                _ => r.id.as_str(),
            };
            *logical.entry(group).or_default() |= r.unread != 0;
            starred |= r.starred;
            has_att |= r.has_att;
            last = last.max(r.received_at);
            if subject.is_empty() && !r.subject.is_empty() {
                subject.clone_from(&r.subject);
            }
            if let Some(from) =
                util::from_json_or::<Option<EmailAddress>>(r.from_json.as_deref(), None)
                && !from.address.is_empty()
            {
                let k = from.address.to_lowercase();
                participants.retain(|(key, _)| *key != k);
                participants.push((k, from));
            }
        }
        let skip = participants.len().saturating_sub(20);
        let participants: Vec<EmailAddress> =
            participants.into_iter().skip(skip).map(|p| p.1).collect();
        let local_drafts: i64 = c
            .prepare_cached(
                "SELECT count(*) FROM drafts WHERE conversation_id = ?1 AND send_job_id IS NULL",
            )?
            .query_row([id.as_str()], |r| r.get(0))?;
        let snippet = rows.last().map_or_else(String::new, |r| r.snippet.clone());
        let count = i64::try_from(logical.len()).unwrap_or(i64::MAX);
        let unread = i64::try_from(logical.values().filter(|u| **u).count()).unwrap_or(i64::MAX);
        c.prepare_cached(
            "UPDATE conversations SET
               subject = ?1, snippet = ?2, participants_json = ?3,
               last_message_at = CASE WHEN ?5 > 0 THEN ?4 ELSE last_message_at END,
               message_count = ?5, unread_count = ?6, draft_count = ?7,
               has_attachments = ?8, starred = ?9,
               n_inbox = ?10, n_archive = ?11, n_sent = ?12, n_drafts = ?13,
               n_trash = ?14, n_junk = ?15, updated_at = ?16
             WHERE id = ?17",
        )?
        .execute(params![
            subject,
            snippet,
            util::to_json(&participants)?,
            last,
            count,
            unread,
            n[3] + local_drafts,
            has_att,
            starred,
            n[0],
            n[1],
            n[2],
            n[3],
            n[4],
            n[5],
            tx.now,
            id
        ])?;
    }
    Ok(())
}
