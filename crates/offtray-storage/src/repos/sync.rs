//! Per-account sync cursor and sync-state fields (backing contracts `SyncState`).
//!
//! The cursor is normally written by `Store::commit_sync_batch`, atomically
//! with the batch it belongs to.

use offtray_contracts::capabilities::TlsInfo;
use offtray_contracts::domain::{SyncCoverage, SyncPhase, SyncProgress, SyncState};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::ids::{AccountId, Instant};
use offtray_contracts::provider::SyncChange;
use rusqlite::{OptionalExtension, params};

use super::{execute_named, repo};
use crate::error::{Result, StorageError};
use crate::util::{self, enum_parse, enum_str};

repo!(
    /// Sync cursors and sync state.
    Sync,
    SyncMut
);

/// Changes to the stored sync state. `None` keeps a field; `Some(None)`
/// clears a nullable one.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[allow(clippy::option_option)]
pub struct SyncStatePatch {
    pub phase: Option<SyncPhase>,
    pub last_success_at: Option<Option<Instant>>,
    pub last_attempt_at: Option<Option<Instant>>,
    pub next_retry_at: Option<Option<Instant>>,
    pub error_category: Option<Option<ErrorCategory>>,
    /// Redacted, display-safe text only (capped at 500 characters).
    pub error_message: Option<Option<String>>,
    pub progress: Option<Option<SyncProgress>>,
    pub coverage_complete: Option<bool>,
    pub tls: Option<Option<TlsInfo>>,
}

impl Sync<'_> {
    pub fn cursor(&self, account: &AccountId) -> Result<Option<String>> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT cursor FROM sync_cursors WHERE account_id = ?1")?
            .query_row([account.as_str()], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten())
    }

    /// Contracts `SyncState`, including mutation counts and local coverage.
    pub fn state(&self, account: &AccountId) -> Result<SyncState> {
        type Row = (
            String,
            Option<i64>,
            Option<i64>,
            Option<i64>,
            Option<String>,
            Option<String>,
            Option<i64>,
            Option<i64>,
            i64,
            Option<String>,
        );
        let c = self.rx.conn;
        let row: Option<Row> = c
            .prepare_cached(
                "SELECT phase, last_success_at, last_attempt_at, next_retry_at, error_category,
                   error_message, progress_done, progress_total, coverage_complete, tls_json
                 FROM sync_cursors WHERE account_id = ?1",
            )?
            .query_row([account.as_str()], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                    r.get(7)?,
                    r.get(8)?,
                    r.get(9)?,
                ))
            })
            .optional()?;
        let (pending, failed): (i64, i64) = c
            .prepare_cached(
                "SELECT coalesce(sum(status IN ('queued','in_flight')), 0),
                        coalesce(sum(status = 'failed'), 0)
                 FROM pending_mutations WHERE account_id = ?1",
            )?
            .query_row([account.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let (n, oldest): (i64, Option<i64>) = c
            .prepare_cached(
                "SELECT count(*), min(received_at) FROM messages WHERE account_id = ?1",
            )?
            .query_row([account.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))?;
        let Some(r) = row else {
            return Err(StorageError::NotFound("account"));
        };
        Ok(SyncState {
            phase: enum_parse(&r.0).unwrap_or(SyncPhase::Idle),
            last_success_at: util::opt_instant(r.1),
            last_attempt_at: util::opt_instant(r.2),
            next_retry_at: util::opt_instant(r.3),
            error_category: r.4.as_deref().and_then(enum_parse),
            error_message: r.5,
            pending_mutations: util::count(pending),
            failed_mutations: util::count(failed),
            progress: r.6.map(|done| SyncProgress {
                done: util::count(done),
                total: r.7.map(util::count),
            }),
            coverage: SyncCoverage {
                oldest_synced_at: util::opt_instant(oldest),
                complete: r.8 == 1,
                message_count: util::count(n),
            },
            tls: util::from_json_or(r.9.as_deref(), None),
        })
    }
}

/// What [`SyncMut::apply`] did with one change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppliedChange {
    MailboxUpserted(offtray_contracts::ids::MailboxId),
    /// False when the mailbox was unknown.
    MailboxRemoved(bool),
    MessageUpserted(super::messages::UpsertResult),
    /// Flags or membership changed; false when the message key was unknown.
    MessageUpdated(bool),
    /// False when the message key was unknown.
    MessageRemoved(bool),
    /// Number of message copies dropped by a mailbox reset.
    MailboxReset(u64),
}

impl SyncMut<'_> {
    /// Apply one provider change through the repositories (inside the
    /// caller's transaction, typically `Store::commit_sync_batch`).
    pub fn apply(&self, account: &AccountId, change: &SyncChange) -> Result<AppliedChange> {
        let tx = self.tx;
        Ok(match change {
            SyncChange::MailboxUpsert { mailbox } => {
                AppliedChange::MailboxUpserted(tx.mailboxes().upsert(account, mailbox)?)
            }
            SyncChange::MailboxRemove { mailbox_key } => {
                AppliedChange::MailboxRemoved(tx.mailboxes().remove(account, mailbox_key)?)
            }
            SyncChange::MessageUpsert { message } => {
                AppliedChange::MessageUpserted(tx.messages().upsert(
                    account,
                    message,
                    &super::messages::UpsertOptions::default(),
                )?)
            }
            SyncChange::MessageFlags { key, flags } => {
                AppliedChange::MessageUpdated(tx.messages().set_flags(account, key, *flags)?)
            }
            SyncChange::MessageMailboxes { key, add, remove } => AppliedChange::MessageUpdated(
                tx.messages()
                    .apply_mailbox_delta(account, key, add, remove)?,
            ),
            SyncChange::MessageRemove { key } => {
                AppliedChange::MessageRemoved(tx.messages().remove(account, key)?)
            }
            SyncChange::MailboxReset { mailbox_key } => AppliedChange::MailboxReset(
                tx.mailboxes().drop_all_locations(account, mailbox_key)?,
            ),
        })
    }

    fn ensure(&self, account: &AccountId) -> Result<()> {
        self.tx.conn.execute(
            "INSERT OR IGNORE INTO sync_cursors (account_id, updated_at)
             SELECT id, ?2 FROM accounts WHERE id = ?1",
            params![account.as_str(), self.tx.now],
        )?;
        if !self
            .tx
            .conn
            .prepare_cached("SELECT 1 FROM sync_cursors WHERE account_id = ?1")?
            .exists([account.as_str()])?
        {
            return Err(StorageError::NotFound("account"));
        }
        Ok(())
    }

    /// Set (or clear, after `invalid_cursor`) the cursor. Prefer
    /// `Store::commit_sync_batch`, which writes it with its batch.
    pub fn set_cursor(&self, account: &AccountId, cursor: Option<&str>) -> Result<()> {
        self.ensure(account)?;
        self.tx.conn.execute(
            "UPDATE sync_cursors SET cursor = ?1, updated_at = ?2 WHERE account_id = ?3",
            params![cursor, self.tx.now, account.as_str()],
        )?;
        Ok(())
    }

    pub fn update(&self, account: &AccountId, patch: &SyncStatePatch) -> Result<()> {
        self.ensure(account)?;
        let set = |b: bool| util::bool_int(b);
        let ms = |v: &Option<Option<Instant>>| v.flatten().map(Instant::as_millis);
        let phase = patch.phase.map(|p| enum_str(&p));
        let err_cat = patch.error_category.flatten().map(|c| enum_str(&c));
        let err_msg = patch
            .error_message
            .as_ref()
            .and_then(|m| m.as_deref())
            .map(|m| util::truncate_chars(m, 500).to_owned());
        let progress = patch.progress.flatten();
        let p_done = progress.map(|p| util::sql_u64(p.done));
        let p_total = progress.and_then(|p| p.total).map(util::sql_u64);
        let tls = match &patch.tls {
            Some(Some(t)) => Some(util::to_json(t)?),
            _ => None,
        };
        let (s_phase, s_succ, s_att, s_retry, s_cat, s_msg, s_prog, s_cov, s_tls) = (
            set(patch.phase.is_some()),
            set(patch.last_success_at.is_some()),
            set(patch.last_attempt_at.is_some()),
            set(patch.next_retry_at.is_some()),
            set(patch.error_category.is_some()),
            set(patch.error_message.is_some()),
            set(patch.progress.is_some()),
            set(patch.coverage_complete.is_some()),
            set(patch.tls.is_some()),
        );
        let (succ, att, retry) = (
            ms(&patch.last_success_at),
            ms(&patch.last_attempt_at),
            ms(&patch.next_retry_at),
        );
        let cov = set(patch.coverage_complete.unwrap_or(false));
        execute_named(
            self.tx.conn,
            "UPDATE sync_cursors SET
               phase = CASE WHEN :s_phase THEN :phase ELSE phase END,
               last_success_at = CASE WHEN :s_succ THEN :succ ELSE last_success_at END,
               last_attempt_at = CASE WHEN :s_att THEN :att ELSE last_attempt_at END,
               next_retry_at = CASE WHEN :s_retry THEN :retry ELSE next_retry_at END,
               error_category = CASE WHEN :s_cat THEN :cat ELSE error_category END,
               error_message = CASE WHEN :s_msg THEN :msg ELSE error_message END,
               progress_done = CASE WHEN :s_prog THEN :p_done ELSE progress_done END,
               progress_total = CASE WHEN :s_prog THEN :p_total ELSE progress_total END,
               coverage_complete = CASE WHEN :s_cov THEN :cov ELSE coverage_complete END,
               tls_json = CASE WHEN :s_tls THEN :tls ELSE tls_json END,
               updated_at = :now
             WHERE account_id = :acct",
            &[
                (":s_phase", &s_phase),
                (":phase", &phase),
                (":s_succ", &s_succ),
                (":succ", &succ),
                (":s_att", &s_att),
                (":att", &att),
                (":s_retry", &s_retry),
                (":retry", &retry),
                (":s_cat", &s_cat),
                (":cat", &err_cat),
                (":s_msg", &s_msg),
                (":msg", &err_msg),
                (":s_prog", &s_prog),
                (":p_done", &p_done),
                (":p_total", &p_total),
                (":s_cov", &s_cov),
                (":cov", &cov),
                (":s_tls", &s_tls),
                (":tls", &tls),
                (":now", &self.tx.now),
                (":acct", &account.as_str()),
            ],
        )?;
        Ok(())
    }
}

/// Engine bookkeeping of full passes (schema v3).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReconcileState {
    /// Generation stamped on messages seen by the current full pass.
    pub generation: u64,
    /// A full reconciliation is running: unseen messages are removed when
    /// the pass completes.
    pub reconciling: bool,
    /// Lower bound of the history held locally (`None`: everything).
    pub window_since: Option<Instant>,
    /// A history backfill pass (no window) is running.
    pub backfill: bool,
}

impl Sync<'_> {
    pub fn reconcile_state(&self, account: &AccountId) -> Result<ReconcileState> {
        let row: Option<(i64, i64, Option<i64>, i64)> = self
            .rx
            .conn
            .prepare_cached(
                "SELECT reconcile_gen, reconciling, window_since, backfill FROM sync_cursors
                 WHERE account_id = ?1",
            )?
            .query_row([account.as_str()], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?;
        Ok(
            row.map_or_else(ReconcileState::default, |(g, r, w, b)| ReconcileState {
                generation: util::count(g),
                reconciling: r == 1,
                window_since: util::opt_instant(w),
                backfill: b == 1,
            }),
        )
    }
}

impl SyncMut<'_> {
    pub fn set_reconcile_state(&self, account: &AccountId, state: &ReconcileState) -> Result<()> {
        self.ensure(account)?;
        self.tx.conn.execute(
            "UPDATE sync_cursors SET reconcile_gen = ?1, reconciling = ?2, window_since = ?3,
               backfill = ?4, updated_at = ?5 WHERE account_id = ?6",
            params![
                util::sql_u64(state.generation),
                util::bool_int(state.reconciling),
                state.window_since.map(Instant::as_millis),
                util::bool_int(state.backfill),
                self.tx.now,
                account.as_str()
            ],
        )?;
        Ok(())
    }
}
