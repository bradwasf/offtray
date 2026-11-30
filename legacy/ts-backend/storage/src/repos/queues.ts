import { randomBytes } from 'node:crypto';
import type {
  AccountId,
  ConversationId,
  DraftId,
  ErrorCategory,
  IdentityId,
  OperationId,
  OutboxId,
  OutboxItem,
  OutboxStatus,
} from '@shm/contracts';
import type { Ctx } from '../context';
import { IdempotencyConflictError, NotFoundError, StorageValidationError } from '../errors';
import { type BlobId, newId, parseJson, toIso } from '../util';

/* ========================================================= pending mutations */

export type MutationStatus = 'queued' | 'in_flight' | 'applied' | 'failed';

export interface PendingMutation {
  id: string;
  operationId: OperationId;
  accountId: AccountId;
  type: string;
  payload: unknown;
  undo: unknown;
  status: MutationStatus;
  attempts: number;
  nextAttemptAt: number;
  errorCategory: ErrorCategory | null;
  errorMessage: string | null;
  conversationIds: ConversationId[];
  createdAt: number;
  updatedAt: number;
}

interface MutationRow {
  id: string;
  operation_id: string;
  account_id: string;
  type: string;
  payload_json: string;
  undo_json: string | null;
  status: MutationStatus;
  attempts: number;
  next_attempt_at: number;
  error_category: ErrorCategory | null;
  error_message: string | null;
  created_at: number;
  updated_at: number;
}

/**
 * Durable outbox of provider mutations. Per account the queue is strictly
 * FIFO and single-flight: `claimNext` hands out the oldest queued mutation only
 * when it is due and nothing else of that account is in flight, so operations
 * on the same messages are never reordered. A mutation that fails permanently
 * moves to `failed` and stops blocking the queue.
 */
export class MutationsRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  #toMutation(r: MutationRow): PendingMutation {
    const convs = this.#ctx
      .all<{ conversation_id: string }>(
        'SELECT conversation_id FROM pending_mutation_conversations WHERE mutation_id = ?',
        r.id,
      )
      .map((x) => x.conversation_id as ConversationId);
    return {
      id: r.id,
      operationId: r.operation_id as OperationId,
      accountId: r.account_id as AccountId,
      type: r.type,
      payload: parseJson<unknown>(r.payload_json, null),
      undo: parseJson<unknown>(r.undo_json, null),
      status: r.status,
      attempts: r.attempts,
      nextAttemptAt: r.next_attempt_at,
      errorCategory: r.error_category,
      errorMessage: r.error_message,
      conversationIds: convs,
      createdAt: r.created_at,
      updatedAt: r.updated_at,
    };
  }

  enqueue(input: {
    operationId: OperationId;
    accountId: AccountId;
    type: string;
    payload: unknown;
    undo?: unknown;
    conversationIds?: readonly ConversationId[];
    notBefore?: number;
  }): PendingMutation {
    return this.#ctx.tx(() => {
      const id = newId<string>();
      const now = this.#ctx.now();
      this.#ctx.run(
        `INSERT INTO pending_mutations (id, operation_id, account_id, type, payload_json, undo_json,
           status, attempts, next_attempt_at, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, 'queued', 0, ?, ?, ?)`,
        id,
        input.operationId,
        input.accountId,
        input.type,
        JSON.stringify(input.payload ?? null),
        input.undo === undefined ? null : JSON.stringify(input.undo),
        input.notBefore ?? now,
        now,
        now,
      );
      for (const c of new Set(input.conversationIds ?? [])) {
        const acct = this.#ctx.get<{ account_id: string }>(
          'SELECT account_id FROM conversations WHERE id = ?',
          c,
        );
        if (!acct || acct.account_id !== input.accountId) {
          throw new StorageValidationError('conversation does not belong to the account');
        }
        this.#ctx.run(
          'INSERT INTO pending_mutation_conversations (mutation_id, conversation_id) VALUES (?, ?)',
          id,
          c,
        );
      }
      return this.get(id) as PendingMutation;
    });
  }

  get(id: string): PendingMutation | null {
    const r = this.#ctx.get<MutationRow>('SELECT * FROM pending_mutations WHERE id = ?', id);
    return r ? this.#toMutation(r) : null;
  }

  byOperation(operationId: OperationId): PendingMutation[] {
    return this.#ctx
      .all<MutationRow>(
        'SELECT * FROM pending_mutations WHERE operation_id = ? ORDER BY seq',
        operationId,
      )
      .map((r) => this.#toMutation(r));
  }

  /** Atomically claim the account's next due mutation (see class doc), or null. */
  claimNext(accountId: AccountId, now = this.#ctx.now()): PendingMutation | null {
    return this.#ctx.tx(() => {
      const r = this.#ctx.get<MutationRow>(
        `UPDATE pending_mutations SET status = 'in_flight', attempts = attempts + 1, updated_at = :now
         WHERE id = (
           SELECT id FROM pending_mutations
           WHERE account_id = :acct AND status = 'queued'
             AND NOT EXISTS (SELECT 1 FROM pending_mutations
                             WHERE account_id = :acct AND status = 'in_flight')
           ORDER BY seq LIMIT 1)
         AND next_attempt_at <= :now
         RETURNING *`,
        { acct: accountId, now },
      );
      return r ? this.#toMutation(r) : null;
    });
  }

  complete(id: string): void {
    this.#transition(id, `status = 'applied', error_category = NULL, error_message = NULL`, {});
  }

  /**
   * Record a failure. With `retryAt` the mutation is re-queued for that time
   * (backoff); without it, it is marked `failed` for the owner to see.
   */
  fail(
    id: string,
    error: { category: ErrorCategory; message: string },
    retryAt: number | null,
  ): void {
    this.#transition(
      id,
      `status = CASE WHEN :retryAt IS NULL THEN 'failed' ELSE 'queued' END,
       next_attempt_at = coalesce(:retryAt, next_attempt_at),
       error_category = :cat, error_message = :msg`,
      { retryAt, cat: error.category, msg: error.message.slice(0, 500) },
    );
  }

  #transition(id: string, set: string, params: Record<string, unknown>): void {
    const r = this.#ctx.run(
      `UPDATE pending_mutations SET ${set}, updated_at = :now WHERE id = :id AND status = 'in_flight'`,
      { ...params, id, now: this.#ctx.now() },
    );
    if (r.changes !== 1) throw new StorageValidationError('mutation is not in flight');
  }

  /** Re-queue a failed mutation (owner pressed retry). */
  retry(id: string): void {
    const r = this.#ctx.run(
      `UPDATE pending_mutations SET status = 'queued', next_attempt_at = ?, updated_at = ?
       WHERE id = ? AND status = 'failed'`,
      this.#ctx.now(),
      this.#ctx.now(),
      id,
    );
    if (r.changes !== 1) throw new StorageValidationError('mutation is not failed');
  }

  /** Remove a queued or failed mutation (undo before it ran, or dismissal). */
  discard(id: string): boolean {
    return (
      this.#ctx.run(
        `DELETE FROM pending_mutations WHERE id = ? AND status IN ('queued','failed')`,
        id,
      ).changes === 1
    );
  }

  listFailed(accountId?: AccountId): PendingMutation[] {
    const rows =
      accountId === undefined
        ? this.#ctx.all<MutationRow>(
            `SELECT * FROM pending_mutations WHERE status = 'failed' ORDER BY seq`,
          )
        : this.#ctx.all<MutationRow>(
            `SELECT * FROM pending_mutations WHERE status = 'failed' AND account_id = ? ORDER BY seq`,
            accountId,
          );
    return rows.map((r) => this.#toMutation(r));
  }

  counts(accountId?: AccountId): { queued: number; inFlight: number; failed: number } {
    const r = this.#ctx.get<{ q: number; f: number; x: number }>(
      `SELECT coalesce(sum(status = 'queued'), 0) AS q, coalesce(sum(status = 'in_flight'), 0) AS f,
              coalesce(sum(status = 'failed'), 0) AS x
       FROM pending_mutations WHERE (:acct IS NULL OR account_id = :acct)`,
      { acct: accountId ?? null },
    );
    return { queued: r?.q ?? 0, inFlight: r?.f ?? 0, failed: r?.x ?? 0 };
  }

  /** At startup: nothing can be in flight, so return those to the queue. Returns the count. */
  recoverInFlight(): number {
    return this.#ctx.run(
      `UPDATE pending_mutations SET status = 'queued', updated_at = ? WHERE status = 'in_flight'`,
      this.#ctx.now(),
    ).changes;
  }

  /** Delete applied mutations older than `olderThan` (epoch ms). */
  pruneApplied(olderThan: number): number {
    return this.#ctx.run(
      `DELETE FROM pending_mutations WHERE status = 'applied' AND updated_at < ?`,
      olderThan,
    ).changes;
  }
}

/* ================================================================ operations */

/**
 * Idempotency records: operation id -> stored result. Replaying an operation
 * id returns the original result; reusing it for a different request (other
 * fingerprint) is an `IdempotencyConflictError`.
 */
export class OperationsRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  get<T>(operationId: OperationId): { kind: string; result: T } | null {
    const r = this.#ctx.get<{ kind: string; result_json: string }>(
      'SELECT kind, result_json FROM operations WHERE operation_id = ?',
      operationId,
    );
    return r ? { kind: r.kind, result: parseJson<T>(r.result_json, null as T) } : null;
  }

  /**
   * Run `fn` once per operation id. Inside one transaction: if a result exists
   * it is returned (after checking the fingerprint); otherwise `fn` runs and
   * its JSON-serializable result is stored with its side effects.
   */
  runOnce<T>(
    operationId: OperationId,
    kind: string,
    fingerprint: string | null,
    fn: () => T,
  ): { result: T; replayed: boolean } {
    return this.#ctx.tx(() => {
      const existing = this.#ctx.get<{
        kind: string;
        fingerprint: string | null;
        result_json: string;
      }>(
        'SELECT kind, fingerprint, result_json FROM operations WHERE operation_id = ?',
        operationId,
      );
      if (existing) {
        if (existing.kind !== kind || existing.fingerprint !== fingerprint) {
          throw new IdempotencyConflictError();
        }
        return { result: JSON.parse(existing.result_json) as T, replayed: true };
      }
      const result = fn();
      this.#ctx.run(
        'INSERT INTO operations (operation_id, kind, fingerprint, result_json, created_at) VALUES (?, ?, ?, ?, ?)',
        operationId,
        kind,
        fingerprint,
        JSON.stringify(result ?? null),
        this.#ctx.now(),
      );
      return { result, replayed: false };
    });
  }

  /** Overwrite the stored result (e.g. `queued` -> `applied` after the provider confirmed). */
  updateResult(operationId: OperationId, result: unknown): void {
    const r = this.#ctx.run(
      'UPDATE operations SET result_json = ? WHERE operation_id = ?',
      JSON.stringify(result ?? null),
      operationId,
    );
    if (r.changes !== 1) throw new NotFoundError('operation');
  }

  prune(olderThan: number): number {
    return this.#ctx.run('DELETE FROM operations WHERE created_at < ?', olderThan).changes;
  }
}

/* ================================================================= send jobs */

export interface SendJob extends OutboxItem {
  idempotencyKey: OperationId;
  attempts: number;
  claimedAt: number | null;
  claimToken: string | null;
  rfcMessageId: string | null;
  rawBlobId: BlobId | null;
  identityId: IdentityId | null;
  envelope: { from: string; to: string[] } | null;
  sentAt: number | null;
}

interface JobRow {
  id: string;
  account_id: string;
  draft_id: string | null;
  idempotency_key: string;
  status: OutboxStatus;
  subject: string;
  recipient_count: number;
  send_at: number;
  claimed_at: number | null;
  claim_token: string | null;
  attempts: number;
  rfc_message_id: string | null;
  raw_blob_id: string | null;
  identity_id: string | null;
  envelope_json: string | null;
  error_category: ErrorCategory | null;
  error_message: string | null;
  sent_at: number | null;
  created_at: number;
  updated_at: number;
}

const toJob = (r: JobRow): SendJob => ({
  id: r.id as OutboxId,
  accountId: r.account_id as AccountId,
  draftId: r.draft_id as DraftId | null,
  status: r.status,
  subject: r.subject,
  recipientCount: r.recipient_count,
  sendAt: toIso(r.send_at),
  createdAt: toIso(r.created_at),
  updatedAt: toIso(r.updated_at),
  errorCategory: r.error_category,
  errorMessage: r.error_message,
  idempotencyKey: r.idempotency_key as OperationId,
  attempts: r.attempts,
  claimedAt: r.claimed_at,
  claimToken: r.claim_token,
  rfcMessageId: r.rfc_message_id,
  rawBlobId: r.raw_blob_id as BlobId | null,
  identityId: r.identity_id as IdentityId | null,
  envelope: parseJson<{ from: string; to: string[] } | null>(r.envelope_json, null),
  sentAt: r.sent_at,
});

/** Strip internal fields for the API. */
export function toOutboxItem(j: SendJob): OutboxItem {
  return {
    id: j.id,
    accountId: j.accountId,
    draftId: j.draftId,
    status: j.status,
    subject: j.subject,
    recipientCount: j.recipientCount,
    sendAt: j.sendAt,
    createdAt: j.createdAt,
    updatedAt: j.updatedAt,
    errorCategory: j.errorCategory,
    errorMessage: j.errorMessage,
  };
}

/**
 * Durable send jobs. State machine:
 *   undo_window | scheduled --claim--> sending --> sent | failed | unknown
 *   undo_window | scheduled --cancel--> cancelled
 *   failed --retry (owner action)--> scheduled
 *   unknown is terminal for automation: only `resolveUnknown` (owner action) moves it.
 * `claimDue` is an atomic conditional UPDATE inside BEGIN IMMEDIATE, so of two
 * concurrent claimers (even on separate connections) exactly one wins a job.
 */
export class OutboxRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  /** Idempotent by `idempotencyKey`: a replay returns the existing job unchanged. */
  create(input: {
    idempotencyKey: OperationId;
    accountId: AccountId;
    draftId: DraftId | null;
    sendAt: number;
    /** `undo_window` for an immediate send with Undo Send, `scheduled` for a later time. */
    status: 'undo_window' | 'scheduled';
    subject: string;
    recipientCount: number;
    identityId?: IdentityId | null;
    rfcMessageId?: string | null;
    rawBlobId?: BlobId | null;
    envelope?: { from: string; to: string[] } | null;
  }): { job: SendJob; replayed: boolean } {
    return this.#ctx.tx(() => {
      const existing = this.#ctx.get<JobRow>(
        'SELECT * FROM send_jobs WHERE idempotency_key = ?',
        input.idempotencyKey,
      );
      if (existing) {
        if (existing.account_id !== input.accountId || existing.draft_id !== input.draftId) {
          throw new IdempotencyConflictError();
        }
        return { job: toJob(existing), replayed: true };
      }
      const id = newId<OutboxId>();
      const now = this.#ctx.now();
      this.#ctx.run(
        `INSERT INTO send_jobs (id, account_id, draft_id, idempotency_key, status, subject,
           recipient_count, send_at, rfc_message_id, raw_blob_id, identity_id, envelope_json,
           created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        id,
        input.accountId,
        input.draftId,
        input.idempotencyKey,
        input.status,
        input.subject,
        input.recipientCount,
        input.sendAt,
        input.rfcMessageId ?? null,
        input.rawBlobId ?? null,
        input.identityId ?? null,
        input.envelope ? JSON.stringify(input.envelope) : null,
        now,
        now,
      );
      return { job: this.get(id) as SendJob, replayed: false };
    });
  }

  get(id: OutboxId, scope: { accountId?: AccountId } = {}): SendJob | null {
    const r = this.#ctx.get<JobRow>('SELECT * FROM send_jobs WHERE id = ?', id);
    if (!r || (scope.accountId !== undefined && r.account_id !== scope.accountId)) return null;
    return toJob(r);
  }

  /** Jobs the owner should see (everything not `sent`/`cancelled`, plus recent ones), newest first. */
  list(options: { accountId?: AccountId; includeFinished?: boolean } = {}): SendJob[] {
    return this.#ctx
      .all<JobRow>(
        `SELECT * FROM send_jobs WHERE (:acct IS NULL OR account_id = :acct)
           AND (:all = 1 OR status NOT IN ('sent','cancelled'))
         ORDER BY send_at DESC, id DESC`,
        { acct: options.accountId ?? null, all: options.includeFinished ? 1 : 0 },
      )
      .map(toJob);
  }

  /** Atomically claim the next due job. Returns null when none is due or another claimer won. */
  claimDue(now = this.#ctx.now()): SendJob | null {
    const token = randomBytes(16).toString('base64url');
    return this.#ctx.tx(() => {
      const r = this.#ctx.get<JobRow>(
        `UPDATE send_jobs SET status = 'sending', claimed_at = :now, claim_token = :token,
           attempts = attempts + 1, updated_at = :now
         WHERE id = (SELECT id FROM send_jobs WHERE status IN ('undo_window','scheduled')
                     AND send_at <= :now ORDER BY send_at, id LIMIT 1)
           AND status IN ('undo_window','scheduled')
         RETURNING *`,
        { now, token },
      );
      return r ? toJob(r) : null;
    });
  }

  #finish(id: OutboxId, claimToken: string, set: string, params: Record<string, unknown>): SendJob {
    return this.#ctx.tx(() => {
      const r = this.#ctx.get<JobRow>(
        `UPDATE send_jobs SET ${set}, updated_at = :now
         WHERE id = :id AND status = 'sending' AND claim_token = :token RETURNING *`,
        { ...params, id, token: claimToken, now: this.#ctx.now() },
      );
      if (!r) throw new StorageValidationError('send job is not claimed by this token');
      return toJob(r);
    });
  }

  markSent(id: OutboxId, claimToken: string): SendJob {
    return this.#finish(
      id,
      claimToken,
      `status = 'sent', sent_at = :now, error_category = NULL, error_message = NULL`,
      {},
    );
  }

  /** The provider definitely did not accept the message. */
  markFailed(
    id: OutboxId,
    claimToken: string,
    error: { category: ErrorCategory; message: string },
  ): SendJob {
    return this.#finish(
      id,
      claimToken,
      `status = 'failed', error_category = :cat, error_message = :msg`,
      {
        cat: error.category,
        msg: error.message.slice(0, 500),
      },
    );
  }

  /** The provider may have accepted the message. Never retried automatically. */
  markUnknown(
    id: OutboxId,
    claimToken: string,
    error: { category: ErrorCategory; message: string },
  ): SendJob {
    return this.#finish(
      id,
      claimToken,
      `status = 'unknown', error_category = :cat, error_message = :msg`,
      {
        cat: error.category,
        msg: error.message.slice(0, 500),
      },
    );
  }

  /** Cancel inside the Undo Send window or before a scheduled time. Null if it is too late. */
  cancel(id: OutboxId, scope: { accountId?: AccountId } = {}): SendJob | null {
    return this.#ctx.tx(() => {
      if (!this.get(id, scope)) throw new NotFoundError('outbox item');
      const r = this.#ctx.get<JobRow>(
        `UPDATE send_jobs SET status = 'cancelled', updated_at = ?
         WHERE id = ? AND status IN ('undo_window','scheduled') RETURNING *`,
        this.#ctx.now(),
        id,
      );
      return r ? toJob(r) : null;
    });
  }

  /** Owner chose to try a failed send again. */
  retryFailed(id: OutboxId, sendAt = this.#ctx.now()): SendJob {
    return this.#ctx.tx(() => {
      const r = this.#ctx.get<JobRow>(
        `UPDATE send_jobs SET status = 'scheduled', send_at = ?, claim_token = NULL, claimed_at = NULL,
           error_category = NULL, error_message = NULL, updated_at = ?
         WHERE id = ? AND status = 'failed' RETURNING *`,
        sendAt,
        this.#ctx.now(),
        id,
      );
      if (!r) throw new StorageValidationError('only failed jobs can be retried');
      return toJob(r);
    });
  }

  /**
   * Owner resolution of an `unknown` send after checking the Sent mailbox:
   * `sent` (it went out) or `retry` (send again, explicitly accepting a
   * possible duplicate).
   */
  resolveUnknown(id: OutboxId, resolution: 'sent' | 'retry'): SendJob {
    return this.#ctx.tx(() => {
      const r = this.#ctx.get<JobRow>(
        resolution === 'sent'
          ? `UPDATE send_jobs SET status = 'sent', sent_at = :now, updated_at = :now
             WHERE id = :id AND status = 'unknown' RETURNING *`
          : `UPDATE send_jobs SET status = 'scheduled', send_at = :now, claim_token = NULL,
               claimed_at = NULL, updated_at = :now
             WHERE id = :id AND status = 'unknown' RETURNING *`,
        { id, now: this.#ctx.now() },
      );
      if (!r) throw new StorageValidationError('job is not in the unknown state');
      return toJob(r);
    });
  }

  /**
   * Crash recovery, to run at startup before any worker: every job still
   * `sending` (claimed by a process that died) becomes `unknown`, because the
   * provider may have accepted it. With `staleAfterMs`, only claims older than
   * that are recovered (for use while workers are running).
   */
  recoverInterrupted(staleAfterMs = 0): SendJob[] {
    const cutoff = this.#ctx.now() - staleAfterMs;
    return this.#ctx.tx(() =>
      this.#ctx
        .all<JobRow>(
          `UPDATE send_jobs SET status = 'unknown', error_category = 'ambiguous',
             error_message = 'interrupted while sending', updated_at = :now
           WHERE status = 'sending' AND (claimed_at IS NULL OR claimed_at <= :cutoff) RETURNING *`,
          { now: this.#ctx.now(), cutoff },
        )
        .map(toJob),
    );
  }

  pendingCount(): number {
    return (
      this.#ctx.get<{ n: number }>(
        `SELECT count(*) AS n FROM send_jobs WHERE status IN ('undo_window','scheduled','sending')`,
      )?.n ?? 0
    );
  }
}
