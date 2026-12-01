//! Durable queues: pending provider mutations (outbox of user actions),
//! idempotent operation results, and send jobs.

use std::fmt;
use std::time::Duration;

use offtray_contracts::domain::{OutboxItem, OutboxStatus};
use offtray_contracts::errors::ErrorCategory;
use offtray_contracts::ids::{
    AccountId, ConversationId, DraftId, IdentityId, Instant, OperationId, OutboxId,
};
use rusqlite::{OptionalExtension, Row, params};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Scope, blobs, in_scope, query_named, repo};
use crate::blobs::BlobId;
use crate::error::{Result, StorageError};
use crate::util::{self, enum_str, id_col, opt_id_col, typed_id};

/* ======================================================== pending mutations */

repo!(
    /// Durable outbox of provider mutations. Per account the queue is strictly
    /// FIFO and single-flight: `claim_next` hands out the oldest queued
    /// mutation only when it is due and nothing else of that account is in
    /// flight, so operations on the same messages are never reordered. A
    /// mutation that fails permanently moves to `failed` and stops blocking.
    Mutations,
    MutationsMut
);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MutationStatus {
    Queued,
    InFlight,
    Applied,
    Failed,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingMutation {
    pub id: String,
    pub operation_id: OperationId,
    pub account_id: AccountId,
    pub kind: String,
    pub payload: Value,
    pub undo: Option<Value>,
    pub status: MutationStatus,
    pub attempts: u32,
    pub next_attempt_at: Instant,
    pub error_category: Option<ErrorCategory>,
    pub error_message: Option<String>,
    pub conversation_ids: Vec<ConversationId>,
    pub created_at: Instant,
    pub updated_at: Instant,
}

/// Input of [`MutationsMut::enqueue`].
#[derive(Debug, Clone, PartialEq)]
pub struct NewMutation {
    pub operation_id: OperationId,
    pub account_id: AccountId,
    /// Mutation type (free text chosen by the engine, e.g. `archive`).
    pub kind: String,
    pub payload: Value,
    pub undo: Option<Value>,
    pub conversation_ids: Vec<ConversationId>,
    /// Earliest attempt; defaults to now.
    pub not_before: Option<Instant>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MutationCounts {
    pub queued: u64,
    pub in_flight: u64,
    pub failed: u64,
}

const MUTATION_COLS: &str = "id, operation_id, account_id, type, payload_json, undo_json, status,
  attempts, next_attempt_at, error_category, error_message, created_at, updated_at";

fn mutation_row(r: &Row<'_>) -> rusqlite::Result<PendingMutation> {
    Ok(PendingMutation {
        id: r.get(0)?,
        operation_id: id_col(r, 1)?,
        account_id: id_col(r, 2)?,
        kind: r.get(3)?,
        payload: util::from_json_or(Some(&r.get::<_, String>(4)?), Value::Null),
        undo: util::from_json_or(r.get::<_, Option<String>>(5)?.as_deref(), None),
        status: util::enum_col(r, 6)?,
        attempts: u32::try_from(r.get::<_, i64>(7)?).unwrap_or(u32::MAX),
        next_attempt_at: util::instant(r.get(8)?),
        error_category: util::opt_enum_col(r, 9)?,
        error_message: r.get(10)?,
        conversation_ids: Vec::new(),
        created_at: util::instant(r.get(11)?),
        updated_at: util::instant(r.get(12)?),
    })
}

impl Mutations<'_> {
    fn with_conversations(&self, mut m: PendingMutation) -> Result<PendingMutation> {
        let mut stmt = self.rx.conn.prepare_cached(
            "SELECT conversation_id FROM pending_mutation_conversations WHERE mutation_id = ?1
             ORDER BY conversation_id",
        )?;
        let it = stmt.query_map([m.id.as_str()], |r| id_col(r, 0))?;
        m.conversation_ids = it.collect::<rusqlite::Result<_>>()?;
        Ok(m)
    }

    fn many(&self, sql: &str, p: &super::Named<'_>) -> Result<Vec<PendingMutation>> {
        query_named(self.rx.conn, sql, p, mutation_row)?
            .into_iter()
            .map(|m| self.with_conversations(m))
            .collect()
    }

    pub fn get(&self, id: &str) -> Result<Option<PendingMutation>> {
        Ok(self
            .many(
                &format!("SELECT {MUTATION_COLS} FROM pending_mutations WHERE id = :id"),
                &[(":id", &id)],
            )?
            .into_iter()
            .next())
    }

    pub fn by_operation(&self, op: &OperationId) -> Result<Vec<PendingMutation>> {
        self.many(
            &format!("SELECT {MUTATION_COLS} FROM pending_mutations WHERE operation_id = :op ORDER BY seq"),
            &[(":op", &op.as_str())],
        )
    }

    pub fn list_failed(&self, account: Option<&AccountId>) -> Result<Vec<PendingMutation>> {
        self.many(
            &format!(
                "SELECT {MUTATION_COLS} FROM pending_mutations
                 WHERE status = 'failed' AND (:acct IS NULL OR account_id = :acct) ORDER BY seq"
            ),
            &[(":acct", &account.map(AccountId::as_str))],
        )
    }

    pub fn counts(&self, account: Option<&AccountId>) -> Result<MutationCounts> {
        let (q, f, x): (i64, i64, i64) = self.rx.conn.query_row(
            "SELECT coalesce(sum(status = 'queued'), 0), coalesce(sum(status = 'in_flight'), 0),
                    coalesce(sum(status = 'failed'), 0)
             FROM pending_mutations WHERE (?1 IS NULL OR account_id = ?1)",
            [account.map(AccountId::as_str)],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        Ok(MutationCounts {
            queued: util::count(q),
            in_flight: util::count(f),
            failed: util::count(x),
        })
    }
}

impl MutationsMut<'_> {
    pub fn enqueue(&self, input: &NewMutation) -> Result<PendingMutation> {
        let id = util::new_id()?;
        let now = self.tx.now;
        self.tx.conn.execute(
            "INSERT INTO pending_mutations (id, operation_id, account_id, type, payload_json, undo_json,
               status, attempts, next_attempt_at, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'queued', 0, ?7, ?8, ?8)",
            params![
                id,
                input.operation_id.as_str(),
                input.account_id.as_str(),
                input.kind,
                util::to_json(&input.payload)?,
                input.undo.as_ref().map(util::to_json).transpose()?,
                input.not_before.map_or(now, Instant::as_millis),
                now
            ],
        )?;
        let mut convs = input.conversation_ids.clone();
        convs.sort();
        convs.dedup();
        for c in &convs {
            let owner = self.tx.conversations().account_of(c)?;
            if owner.as_ref() != Some(&input.account_id) {
                return Err(StorageError::Validation(
                    "conversation does not belong to the account",
                ));
            }
            self.tx.conn.execute(
                "INSERT INTO pending_mutation_conversations (mutation_id, conversation_id) VALUES (?1, ?2)",
                params![id, c.as_str()],
            )?;
        }
        self.get(&id)?.ok_or(StorageError::NotFound("mutation"))
    }

    /// Atomically claim the account's next due mutation, or `None`.
    pub fn claim_next(&self, account: &AccountId) -> Result<Option<PendingMutation>> {
        let now = self.tx.now;
        let rows = query_named(
            self.tx.conn,
            &format!(
                "UPDATE pending_mutations SET status = 'in_flight', attempts = attempts + 1, updated_at = :now
                 WHERE id = (
                   SELECT id FROM pending_mutations
                   WHERE account_id = :acct AND status = 'queued'
                     AND NOT EXISTS (SELECT 1 FROM pending_mutations
                                     WHERE account_id = :acct AND status = 'in_flight')
                   ORDER BY seq LIMIT 1)
                 AND next_attempt_at <= :now
                 RETURNING {MUTATION_COLS}"
            ),
            &[(":acct", &account.as_str()), (":now", &now)],
            mutation_row,
        )?;
        rows.into_iter()
            .next()
            .map(|m| self.with_conversations(m))
            .transpose()
    }

    fn transition(&self, id: &str, set: &str, p: &super::Named<'_>) -> Result<()> {
        let sql = format!(
            "UPDATE pending_mutations SET {set}, updated_at = :now WHERE id = :id AND status = 'in_flight'"
        );
        let mut all: Vec<(&str, &dyn rusqlite::ToSql)> = p.to_vec();
        all.push((":id", &id));
        all.push((":now", &self.tx.now));
        let n = super::execute_named(self.tx.conn, &sql, &all)?;
        if n == 1 {
            Ok(())
        } else {
            Err(StorageError::InvalidState("mutation is not in flight"))
        }
    }

    pub fn complete(&self, id: &str) -> Result<()> {
        self.transition(
            id,
            "status = 'applied', error_category = NULL, error_message = NULL",
            &[],
        )
    }

    /// Record a failure: with `retry_at` the mutation is re-queued for that
    /// time (backoff); without it, it becomes `failed` for the owner to see.
    pub fn fail(
        &self,
        id: &str,
        category: ErrorCategory,
        message: &str,
        retry_at: Option<Instant>,
    ) -> Result<()> {
        let retry = retry_at.map(Instant::as_millis);
        let cat = enum_str(&category);
        let msg = util::truncate_chars(message, 500);
        self.transition(
            id,
            "status = CASE WHEN :retry IS NULL THEN 'failed' ELSE 'queued' END,
             next_attempt_at = coalesce(:retry, next_attempt_at),
             error_category = :cat, error_message = :msg",
            &[(":retry", &retry), (":cat", &cat), (":msg", &msg)],
        )
    }

    /// Re-queue a failed mutation (owner pressed retry).
    pub fn retry(&self, id: &str) -> Result<()> {
        let n = self.tx.conn.execute(
            "UPDATE pending_mutations SET status = 'queued', next_attempt_at = ?1, updated_at = ?1
             WHERE id = ?2 AND status = 'failed'",
            params![self.tx.now, id],
        )?;
        if n == 1 {
            Ok(())
        } else {
            Err(StorageError::InvalidState("mutation is not failed"))
        }
    }

    /// Remove a queued or failed mutation (undo before it ran, or dismissal).
    pub fn discard(&self, id: &str) -> Result<bool> {
        let convs: Vec<String> = {
            let mut stmt = self.tx.conn.prepare_cached(
                "SELECT conversation_id FROM pending_mutation_conversations WHERE mutation_id = ?1",
            )?;
            let it = stmt.query_map([id], |r| r.get(0))?;
            it.collect::<rusqlite::Result<_>>()?
        };
        let n = self.tx.conn.execute(
            "DELETE FROM pending_mutations WHERE id = ?1 AND status IN ('queued','failed')",
            [id],
        )?;
        if n == 1 {
            // The conversations it kept alive may now be empty.
            for c in &convs {
                self.tx.mark_dirty(c);
            }
        }
        Ok(n == 1)
    }

    /// At startup nothing can be in flight: return those to the queue.
    pub fn recover_in_flight(&self) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "UPDATE pending_mutations SET status = 'queued', updated_at = ?1 WHERE status = 'in_flight'",
            [self.tx.now],
        )? as u64)
    }

    /// Delete applied mutations last updated before `older_than`.
    pub fn prune_applied(&self, older_than: Instant) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "DELETE FROM pending_mutations WHERE status = 'applied' AND updated_at < ?1",
            [older_than.as_millis()],
        )? as u64)
    }
}

impl Mutations<'_> {
    /// Queued and in-flight mutations of an account, oldest first (stale-state
    /// protection and the worker's timer).
    pub fn list_pending(&self, account: &AccountId) -> Result<Vec<PendingMutation>> {
        self.many(
            &format!(
                "SELECT {MUTATION_COLS} FROM pending_mutations
                 WHERE account_id = :acct AND status IN ('queued','in_flight') ORDER BY seq"
            ),
            &[(":acct", &account.as_str())],
        )
    }

    /// Earliest `next_attempt_at` of the account's queued mutations.
    pub fn next_attempt_at(&self, account: &AccountId) -> Result<Option<Instant>> {
        let v: Option<i64> = self.rx.conn.query_row(
            "SELECT min(next_attempt_at) FROM pending_mutations
             WHERE account_id = ?1 AND status = 'queued'",
            [account.as_str()],
            |r| r.get(0),
        )?;
        Ok(util::opt_instant(v))
    }
}

impl MutationsMut<'_> {
    /// Return an in-flight mutation to the queue without recording a failure
    /// (the attempt was interrupted, e.g. by shutdown).
    pub fn requeue(&self, id: &str, at: Instant) -> Result<()> {
        let at = at.as_millis();
        self.transition(
            id,
            "status = 'queued', next_attempt_at = :at",
            &[(":at", &at)],
        )
    }

    /// Record an already failed mutation (e.g. the failed items of a bulk
    /// mutation whose other items were applied), so its conversations show
    /// the failure.
    pub fn record_failed(
        &self,
        input: &NewMutation,
        category: ErrorCategory,
        message: &str,
    ) -> Result<PendingMutation> {
        let m = self.enqueue(input)?;
        let cat = enum_str(&category);
        let msg = util::truncate_chars(message, 500);
        self.tx.conn.execute(
            "UPDATE pending_mutations SET status = 'failed', error_category = ?1, error_message = ?2
             WHERE id = ?3",
            params![cat, msg, m.id],
        )?;
        self.get(&m.id)?.ok_or(StorageError::NotFound("mutation"))
    }
}

/* ================================================================ operations */

repo!(
    /// Idempotency records: operation id -> stored result. Replaying an id
    /// returns the original result; reusing it for a different request
    /// (other kind or fingerprint) is `IdempotencyConflict`.
    Operations,
    OperationsMut
);

impl Operations<'_> {
    /// Stored (kind, result) of an operation.
    pub fn get(&self, op: &OperationId) -> Result<Option<(String, Value)>> {
        Ok(self
            .rx
            .conn
            .prepare_cached("SELECT kind, result_json FROM operations WHERE operation_id = ?1")?
            .query_row([op.as_str()], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    util::from_json_or(Some(&r.get::<_, String>(1)?), Value::Null),
                ))
            })
            .optional()?)
    }
}

impl<'a> OperationsMut<'a> {
    /// Run `f` once per operation id. If a result is stored it is returned
    /// (`replayed = true`, after checking kind and fingerprint); otherwise
    /// `f` runs in a savepoint and its result is stored with its side
    /// effects. If `f` fails, nothing of it is kept.
    pub fn run_once<T, E, F>(
        &self,
        op: &OperationId,
        kind: &str,
        fingerprint: Option<&str>,
        f: F,
    ) -> std::result::Result<(T, bool), E>
    where
        T: Serialize + DeserializeOwned,
        E: From<StorageError>,
        F: FnOnce(&crate::Tx<'a>) -> std::result::Result<T, E>,
    {
        let existing: Option<(String, Option<String>, String)> = self
            .tx
            .conn
            .prepare_cached(
                "SELECT kind, fingerprint, result_json FROM operations WHERE operation_id = ?1",
            )
            .map_err(|e| E::from(e.into()))?
            .query_row([op.as_str()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
            .optional()
            .map_err(|e| E::from(e.into()))?;
        if let Some((k, fp, json)) = existing {
            if k != kind || fp.as_deref() != fingerprint {
                return Err(E::from(StorageError::IdempotencyConflict));
            }
            let v: T = serde_json::from_str(&json).map_err(|_| {
                E::from(StorageError::Validation(
                    "stored operation result has another shape",
                ))
            })?;
            return Ok((v, true));
        }
        let tx = self.tx;
        tx.savepoint(|tx| {
            let result = f(tx)?;
            let json = util::to_json(&result)?;
            tx.conn
                .execute(
                    "INSERT INTO operations (operation_id, kind, fingerprint, result_json, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![op.as_str(), kind, fingerprint, json, tx.now],
                )
                .map_err(|e| E::from(e.into()))?;
            Ok((result, false))
        })
    }

    /// Overwrite the stored result (e.g. `queued` -> `applied`).
    pub fn update_result(&self, op: &OperationId, result: &Value) -> Result<()> {
        let n = self.tx.conn.execute(
            "UPDATE operations SET result_json = ?1 WHERE operation_id = ?2",
            params![util::to_json(result)?, op.as_str()],
        )?;
        if n == 1 {
            Ok(())
        } else {
            Err(StorageError::NotFound("operation"))
        }
    }

    pub fn prune(&self, older_than: Instant) -> Result<u64> {
        Ok(self.tx.conn.execute(
            "DELETE FROM operations WHERE created_at < ?1",
            [older_than.as_millis()],
        )? as u64)
    }
}

/* ================================================================= send jobs */

repo!(
    /// Durable send jobs. State machine:
    /// `undo_window | scheduled --claim--> sending --> sent | failed | unknown`;
    /// `undo_window | scheduled --cancel--> cancelled`;
    /// `failed --retry_failed (owner)--> scheduled`;
    /// `unknown` is terminal for automation: only `resolve_unknown` (owner) moves it.
    /// `claim_due` is one conditional UPDATE inside `BEGIN IMMEDIATE`, so of
    /// concurrent claimers (other connections or processes) exactly one wins a job.
    Outbox,
    OutboxMut
);

/// SMTP-style envelope kept with a job. `Debug` is redacted.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvelopeRecord {
    pub from: String,
    pub to: Vec<String>,
}

impl fmt::Debug for EnvelopeRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnvelopeRecord")
            .field("from", &"<redacted>")
            .field("to", &format_args!("<{} recipients>", self.to.len()))
            .finish()
    }
}

/// Initial state of a new job.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InitialSendStatus {
    /// Immediate send, cancellable until `send_at` (Undo Send).
    UndoWindow,
    /// Send at a later time.
    Scheduled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSendJob {
    pub idempotency_key: OperationId,
    pub account_id: AccountId,
    pub draft_id: Option<DraftId>,
    pub send_at: Instant,
    pub status: InitialSendStatus,
    pub subject: String,
    pub recipient_count: u64,
    pub identity_id: Option<IdentityId>,
    pub rfc_message_id: Option<String>,
    /// The built message (a registered blob of the same account).
    pub raw_blob_id: Option<BlobId>,
    pub envelope: Option<EnvelopeRecord>,
}

/// A stored job. `claim_token` is set while `sending`. `Debug` omits the subject.
#[derive(Clone, PartialEq, Eq)]
pub struct SendJob {
    pub item: OutboxItem,
    pub idempotency_key: OperationId,
    pub attempts: u32,
    pub claimed_at: Option<Instant>,
    pub claim_token: Option<String>,
    pub rfc_message_id: Option<String>,
    pub raw_blob_id: Option<BlobId>,
    pub identity_id: Option<IdentityId>,
    pub envelope: Option<EnvelopeRecord>,
    pub sent_at: Option<Instant>,
}

impl fmt::Debug for SendJob {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendJob")
            .field("id", &self.item.id)
            .field("account_id", &self.item.account_id)
            .field("status", &self.item.status)
            .field("send_at", &self.item.send_at)
            .field("attempts", &self.attempts)
            .finish_non_exhaustive()
    }
}

/// Owner resolution of an `unknown` send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnknownResolution {
    /// It went out (seen in the Sent mailbox).
    Sent,
    /// Send again, explicitly accepting a possible duplicate.
    Retry,
}

const JOB_COLS: &str = "id, account_id, draft_id, idempotency_key, status, subject, recipient_count,
  send_at, claimed_at, claim_token, attempts, rfc_message_id, raw_blob_id, identity_id, envelope_json,
  error_category, error_message, sent_at, created_at, updated_at";

fn job_row(r: &Row<'_>) -> rusqlite::Result<SendJob> {
    let raw: Option<String> = r.get(12)?;
    let raw_blob_id = raw.map(BlobId::new).transpose().map_err(|_| {
        rusqlite::Error::FromSqlConversionFailure(
            12,
            rusqlite::types::Type::Text,
            Box::from("blob id"),
        )
    })?;
    Ok(SendJob {
        item: OutboxItem {
            id: id_col(r, 0)?,
            account_id: id_col(r, 1)?,
            draft_id: opt_id_col(r, 2)?,
            status: util::enum_col(r, 4)?,
            subject: r.get(5)?,
            recipient_count: util::count(r.get(6)?),
            send_at: util::instant(r.get(7)?),
            created_at: util::instant(r.get(18)?),
            updated_at: util::instant(r.get(19)?),
            error_category: util::opt_enum_col(r, 15)?,
            error_message: r.get(16)?,
            // The engine fills in the owner decisions the item waits for.
            actions: Vec::new(),
        },
        idempotency_key: id_col(r, 3)?,
        claimed_at: util::opt_instant(r.get(8)?),
        claim_token: r.get(9)?,
        attempts: u32::try_from(r.get::<_, i64>(10)?).unwrap_or(u32::MAX),
        rfc_message_id: r.get(11)?,
        raw_blob_id,
        identity_id: opt_id_col(r, 13)?,
        envelope: util::from_json_or(r.get::<_, Option<String>>(14)?.as_deref(), None),
        sent_at: util::opt_instant(r.get(17)?),
    })
}

impl Outbox<'_> {
    pub fn get(&self, id: &OutboxId, scope: Scope<'_>) -> Result<Option<SendJob>> {
        let j = query_named(
            self.rx.conn,
            &format!("SELECT {JOB_COLS} FROM send_jobs WHERE id = :id"),
            &[(":id", &id.as_str())],
            job_row,
        )?
        .into_iter()
        .next();
        Ok(j.filter(|j| in_scope(scope, j.item.account_id.as_str())))
    }

    /// Jobs the owner should see (everything not `sent`/`cancelled` unless
    /// `include_finished`), latest send time first.
    pub fn list(
        &self,
        account: Option<&AccountId>,
        include_finished: bool,
    ) -> Result<Vec<SendJob>> {
        query_named(
            self.rx.conn,
            &format!(
                "SELECT {JOB_COLS} FROM send_jobs WHERE (:acct IS NULL OR account_id = :acct)
                   AND (:all = 1 OR status NOT IN ('sent','cancelled'))
                 ORDER BY send_at DESC, id DESC"
            ),
            &[
                (":acct", &account.map(AccountId::as_str)),
                (":all", &util::bool_int(include_finished)),
            ],
            job_row,
        )
    }

    /// Jobs not yet finished: `undo_window`, `scheduled` and `sending`.
    pub fn pending_count(&self) -> Result<u64> {
        let n: i64 = self.rx.conn.query_row(
            "SELECT count(*) FROM send_jobs WHERE status IN ('undo_window','scheduled','sending')",
            [],
            |r| r.get(0),
        )?;
        Ok(util::count(n))
    }
}

impl Outbox<'_> {
    pub fn by_idempotency_key(&self, key: &OperationId) -> Result<Option<SendJob>> {
        Ok(query_named(
            self.rx.conn,
            &format!("SELECT {JOB_COLS} FROM send_jobs WHERE idempotency_key = :k"),
            &[(":k", &key.as_str())],
            job_row,
        )?
        .into_iter()
        .next())
    }

    /// The job `claim_due` would claim now, with its current status.
    pub fn next_due(&self) -> Result<Option<SendJob>> {
        Ok(query_named(
            self.rx.conn,
            &format!(
                "SELECT {JOB_COLS} FROM send_jobs WHERE status IN ('undo_window','scheduled')
                   AND send_at <= :now ORDER BY send_at, id LIMIT 1"
            ),
            &[(":now", &self.rx.now)],
            job_row,
        )?
        .into_iter()
        .next())
    }

    /// Earliest send time of the jobs not yet handed to the provider (for
    /// arming one timer instead of polling).
    pub fn next_send_at(&self) -> Result<Option<Instant>> {
        let v: Option<i64> = self.rx.conn.query_row(
            "SELECT min(send_at) FROM send_jobs WHERE status IN ('undo_window','scheduled')",
            [],
            |r| r.get(0),
        )?;
        Ok(util::opt_instant(v))
    }
}

impl OutboxMut<'_> {
    /// Idempotent by `idempotency_key`: a replay returns the existing job
    /// unchanged (`true`); the same key for another account or draft is a conflict.
    pub fn create(&self, input: &NewSendJob) -> Result<(SendJob, bool)> {
        let existing = query_named(
            self.tx.conn,
            &format!("SELECT {JOB_COLS} FROM send_jobs WHERE idempotency_key = :k"),
            &[(":k", &input.idempotency_key.as_str())],
            job_row,
        )?
        .into_iter()
        .next();
        if let Some(j) = existing {
            if j.item.account_id != input.account_id || j.item.draft_id != input.draft_id {
                return Err(StorageError::IdempotencyConflict);
            }
            return Ok((j, true));
        }
        if !self.tx.accounts().exists(&input.account_id)? {
            return Err(StorageError::NotFound("account"));
        }
        if let Some(b) = &input.raw_blob_id {
            blobs::require_for_account(self.tx, b, input.account_id.as_str())?;
        }
        let id: OutboxId = typed_id()?;
        let status = match input.status {
            InitialSendStatus::UndoWindow => OutboxStatus::UndoWindow,
            InitialSendStatus::Scheduled => OutboxStatus::Scheduled,
        };
        self.tx.conn.execute(
            "INSERT INTO send_jobs (id, account_id, draft_id, idempotency_key, status, subject,
               recipient_count, send_at, rfc_message_id, raw_blob_id, identity_id, envelope_json,
               created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?13)",
            params![
                id.as_str(),
                input.account_id.as_str(),
                input.draft_id.as_ref().map(DraftId::as_str),
                input.idempotency_key.as_str(),
                enum_str(&status),
                input.subject,
                util::sql_u64(input.recipient_count),
                input.send_at.as_millis(),
                input.rfc_message_id,
                input.raw_blob_id.as_ref().map(BlobId::as_str),
                input.identity_id.as_ref().map(IdentityId::as_str),
                input.envelope.as_ref().map(util::to_json).transpose()?,
                self.tx.now
            ],
        )?;
        Ok((
            self.get(&id, None)?
                .ok_or(StorageError::NotFound("outbox item"))?,
            false,
        ))
    }

    /// Atomically claim the next due job (`send_at <= now`). Returns it with
    /// a fresh `claim_token`, or `None` when none is due or another claimer
    /// won.
    pub fn claim_due(&self) -> Result<Option<SendJob>> {
        let mut raw = [0u8; 16];
        aws_lc_rs::rand::fill(&mut raw)?;
        let token: String = raw.iter().fold(String::with_capacity(32), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        });
        Ok(query_named(
            self.tx.conn,
            &format!(
                "UPDATE send_jobs SET status = 'sending', claimed_at = :now, claim_token = :token,
                   attempts = attempts + 1, updated_at = :now
                 WHERE id = (SELECT id FROM send_jobs WHERE status IN ('undo_window','scheduled')
                             AND send_at <= :now ORDER BY send_at, id LIMIT 1)
                   AND status IN ('undo_window','scheduled')
                 RETURNING {JOB_COLS}"
            ),
            &[(":now", &self.tx.now), (":token", &token)],
            job_row,
        )?
        .into_iter()
        .next())
    }

    fn finish(
        &self,
        id: &OutboxId,
        token: &str,
        set: &str,
        p: &super::Named<'_>,
    ) -> Result<SendJob> {
        let mut all: Vec<(&str, &dyn rusqlite::ToSql)> = p.to_vec();
        let id_s = id.as_str();
        all.push((":id", &id_s));
        all.push((":token", &token));
        all.push((":now", &self.tx.now));
        query_named(
            self.tx.conn,
            &format!(
                "UPDATE send_jobs SET {set}, updated_at = :now
                 WHERE id = :id AND status = 'sending' AND claim_token = :token RETURNING {JOB_COLS}"
            ),
            &all,
            job_row,
        )?
        .into_iter()
        .next()
        .ok_or(StorageError::InvalidState("send job is not claimed by this token"))
    }

    pub fn mark_sent(&self, id: &OutboxId, claim_token: &str) -> Result<SendJob> {
        self.finish(
            id,
            claim_token,
            "status = 'sent', sent_at = :now, error_category = NULL, error_message = NULL",
            &[],
        )
    }

    /// The provider definitely did not accept the message.
    pub fn mark_failed(
        &self,
        id: &OutboxId,
        claim_token: &str,
        category: ErrorCategory,
        message: &str,
    ) -> Result<SendJob> {
        let cat = enum_str(&category);
        let msg = util::truncate_chars(message, 500);
        self.finish(
            id,
            claim_token,
            "status = 'failed', error_category = :cat, error_message = :msg",
            &[(":cat", &cat), (":msg", &msg)],
        )
    }

    /// The provider may have accepted the message. Never retried automatically.
    pub fn mark_unknown(
        &self,
        id: &OutboxId,
        claim_token: &str,
        category: ErrorCategory,
        message: &str,
    ) -> Result<SendJob> {
        let cat = enum_str(&category);
        let msg = util::truncate_chars(message, 500);
        self.finish(
            id,
            claim_token,
            "status = 'unknown', error_category = :cat, error_message = :msg",
            &[(":cat", &cat), (":msg", &msg)],
        )
    }

    /// Cancel inside the Undo Send window or before the scheduled time.
    /// `Ok(None)` when it is too late; `NotFound` when it does not exist in scope.
    pub fn cancel(&self, id: &OutboxId, scope: Scope<'_>) -> Result<Option<SendJob>> {
        if self.get(id, scope)?.is_none() {
            return Err(StorageError::NotFound("outbox item"));
        }
        Ok(query_named(
            self.tx.conn,
            &format!(
                "UPDATE send_jobs SET status = 'cancelled', updated_at = :now
                 WHERE id = :id AND status IN ('undo_window','scheduled') RETURNING {JOB_COLS}"
            ),
            &[(":now", &self.tx.now), (":id", &id.as_str())],
            job_row,
        )?
        .into_iter()
        .next())
    }

    /// Owner chose to try a failed send again at `send_at` (default now).
    pub fn retry_failed(&self, id: &OutboxId, send_at: Option<Instant>) -> Result<SendJob> {
        let at = send_at.map_or(self.tx.now, Instant::as_millis);
        query_named(
            self.tx.conn,
            &format!(
                "UPDATE send_jobs SET status = 'scheduled', send_at = :at, claim_token = NULL, claimed_at = NULL,
                   error_category = NULL, error_message = NULL, updated_at = :now
                 WHERE id = :id AND status = 'failed' RETURNING {JOB_COLS}"
            ),
            &[(":at", &at), (":now", &self.tx.now), (":id", &id.as_str())],
            job_row,
        )?
        .into_iter()
        .next()
        .ok_or(StorageError::InvalidState("only failed jobs can be retried"))
    }

    /// Owner resolution of an `unknown` send after checking the Sent mailbox.
    pub fn resolve_unknown(&self, id: &OutboxId, resolution: UnknownResolution) -> Result<SendJob> {
        let sql = match resolution {
            UnknownResolution::Sent => format!(
                "UPDATE send_jobs SET status = 'sent', sent_at = :now, updated_at = :now
                 WHERE id = :id AND status = 'unknown' RETURNING {JOB_COLS}"
            ),
            UnknownResolution::Retry => format!(
                "UPDATE send_jobs SET status = 'scheduled', send_at = :now, claim_token = NULL,
                   claimed_at = NULL, updated_at = :now
                 WHERE id = :id AND status = 'unknown' RETURNING {JOB_COLS}"
            ),
        };
        query_named(
            self.tx.conn,
            &sql,
            &[(":now", &self.tx.now), (":id", &id.as_str())],
            job_row,
        )?
        .into_iter()
        .next()
        .ok_or(StorageError::InvalidState(
            "job is not in the unknown state",
        ))
    }

    /// The owner returns the draft of an `unknown` send, or of a held
    /// (failed) one, to Drafts: the job ends `cancelled`. `InvalidState`
    /// for any other status.
    pub fn restore(&self, id: &OutboxId) -> Result<SendJob> {
        query_named(
            self.tx.conn,
            &format!(
                "UPDATE send_jobs SET status = 'cancelled', updated_at = :now
                 WHERE id = :id AND status IN ('unknown','failed') RETURNING {JOB_COLS}"
            ),
            &[(":now", &self.tx.now), (":id", &id.as_str())],
            job_row,
        )?
        .into_iter()
        .next()
        .ok_or(StorageError::InvalidState(
            "only unknown or failed jobs can be restored",
        ))
    }

    /// Drops the sealed raw message of a job that no longer needs it (sent,
    /// cancelled, or failed with its draft restored): the reference is
    /// cleared and the blob unregistered (its file is deleted after
    /// commit). Returns whether there was one. Refused while the job can
    /// still be sent.
    pub fn release_raw_blob(&self, id: &OutboxId) -> Result<bool> {
        let row: Option<(String, Option<String>)> = self
            .tx
            .conn
            .prepare_cached("SELECT status, raw_blob_id FROM send_jobs WHERE id = ?1")?
            .query_row([id.as_str()], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        let Some((status, blob)) = row else {
            return Err(StorageError::NotFound("outbox item"));
        };
        if matches!(status.as_str(), "undo_window" | "scheduled" | "sending") {
            return Err(StorageError::InvalidState("the job may still be sent"));
        }
        let Some(blob) = blob else { return Ok(false) };
        self.tx.conn.execute(
            "UPDATE send_jobs SET raw_blob_id = NULL WHERE id = ?1",
            [id.as_str()],
        )?;
        let blob = BlobId::new(blob).map_err(|_| StorageError::Validation("blob id"))?;
        let still: i64 = self.tx.conn.query_row(
            "SELECT count(*) FROM send_jobs WHERE raw_blob_id = ?1",
            [blob.as_str()],
            |r| r.get(0),
        )?;
        if still == 0 {
            crate::repos::blobs::forget(self.tx, &blob)?;
        }
        Ok(true)
    }

    /// Crash recovery, to run at startup before any worker: every job still
    /// `sending` (claimed by a process that died) becomes `unknown`, because
    /// the provider may have accepted it. With `stale_after`, only claims
    /// older than that are recovered (for use while workers are running).
    pub fn recover_interrupted(&self, stale_after: Duration) -> Result<Vec<SendJob>> {
        let cutoff = self
            .tx
            .now
            .saturating_sub(i64::try_from(stale_after.as_millis()).unwrap_or(i64::MAX));
        query_named(
            self.tx.conn,
            &format!(
                "UPDATE send_jobs SET status = 'unknown', error_category = 'ambiguous',
                   error_message = 'interrupted while sending', updated_at = :now
                 WHERE status = 'sending' AND (claimed_at IS NULL OR claimed_at <= :cutoff)
                 RETURNING {JOB_COLS}"
            ),
            &[(":now", &self.tx.now), (":cutoff", &cutoff)],
            job_row,
        )
    }
}
