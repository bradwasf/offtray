import type { AccountId, ErrorCategory, SyncPhase, SyncState, TlsInfo } from '@shm/contracts';
import type { Ctx } from '../context';
import { NotFoundError } from '../errors';
import { parseJson, toInt, toIso } from '../util';

export interface SyncStatePatch {
  phase?: SyncPhase;
  lastSuccessAt?: number | null;
  lastAttemptAt?: number | null;
  nextRetryAt?: number | null;
  errorCategory?: ErrorCategory | null;
  /** Redacted, display-safe text only. */
  errorMessage?: string | null;
  progress?: { done: number; total: number | null } | null;
  coverageComplete?: boolean;
  tls?: TlsInfo | null;
}

interface Row {
  cursor: string | null;
  phase: SyncPhase;
  last_success_at: number | null;
  last_attempt_at: number | null;
  next_retry_at: number | null;
  error_category: ErrorCategory | null;
  error_message: string | null;
  progress_done: number | null;
  progress_total: number | null;
  coverage_complete: number;
  tls_json: string | null;
}

const has = <K extends keyof SyncStatePatch>(p: SyncStatePatch, k: K): boolean => k in p;

export class SyncRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  #ensure(accountId: AccountId): void {
    const r = this.#ctx.run(
      `INSERT OR IGNORE INTO sync_cursors (account_id, updated_at)
       SELECT id, ? FROM accounts WHERE id = ?`,
      this.#ctx.now(),
      accountId,
    );
    if (
      r.changes === 0 &&
      !this.#ctx.get('SELECT 1 FROM sync_cursors WHERE account_id = ?', accountId)
    ) {
      throw new NotFoundError('account');
    }
  }

  getCursor(accountId: AccountId): string | null {
    return (
      this.#ctx.get<{ cursor: string | null }>(
        'SELECT cursor FROM sync_cursors WHERE account_id = ?',
        accountId,
      )?.cursor ?? null
    );
  }

  setCursor(accountId: AccountId, cursor: string | null): void {
    this.#ctx.tx(() => {
      this.#ensure(accountId);
      this.#ctx.run(
        'UPDATE sync_cursors SET cursor = ?, updated_at = ? WHERE account_id = ?',
        cursor,
        this.#ctx.now(),
        accountId,
      );
    });
  }

  /**
   * Apply a batch of changes and persist its cursor ATOMICALLY: `apply` runs
   * inside the transaction (call repository methods from it; they join it),
   * then the cursor is written, then aggregates are recomputed, then COMMIT.
   * If `apply` throws nothing is committed, including the cursor.
   */
  commitBatch<T>(
    accountId: AccountId,
    cursor: string,
    apply: () => T,
    progress?: { done: number; total: number | null } | null,
  ): T {
    return this.#ctx.tx(() => {
      const result = apply();
      this.setCursor(accountId, cursor);
      if (progress !== undefined) this.update(accountId, { progress });
      return result;
    });
  }

  update(accountId: AccountId, patch: SyncStatePatch): void {
    this.#ctx.tx(() => {
      this.#ensure(accountId);
      this.#ctx.run(
        `UPDATE sync_cursors SET
           phase = CASE WHEN :setPhase THEN :phase ELSE phase END,
           last_success_at = CASE WHEN :setSuccess THEN :success ELSE last_success_at END,
           last_attempt_at = CASE WHEN :setAttempt THEN :attempt ELSE last_attempt_at END,
           next_retry_at = CASE WHEN :setRetry THEN :retry ELSE next_retry_at END,
           error_category = CASE WHEN :setErrCat THEN :errCat ELSE error_category END,
           error_message = CASE WHEN :setErrMsg THEN :errMsg ELSE error_message END,
           progress_done = CASE WHEN :setProgress THEN :pDone ELSE progress_done END,
           progress_total = CASE WHEN :setProgress THEN :pTotal ELSE progress_total END,
           coverage_complete = CASE WHEN :setCoverage THEN :coverage ELSE coverage_complete END,
           tls_json = CASE WHEN :setTls THEN :tls ELSE tls_json END,
           updated_at = :now
         WHERE account_id = :acct`,
        {
          acct: accountId,
          now: this.#ctx.now(),
          setPhase: toInt(has(patch, 'phase')),
          phase: patch.phase ?? 'idle',
          setSuccess: toInt(has(patch, 'lastSuccessAt')),
          success: patch.lastSuccessAt ?? null,
          setAttempt: toInt(has(patch, 'lastAttemptAt')),
          attempt: patch.lastAttemptAt ?? null,
          setRetry: toInt(has(patch, 'nextRetryAt')),
          retry: patch.nextRetryAt ?? null,
          setErrCat: toInt(has(patch, 'errorCategory')),
          errCat: patch.errorCategory ?? null,
          setErrMsg: toInt(has(patch, 'errorMessage')),
          errMsg: patch.errorMessage?.slice(0, 500) ?? null,
          setProgress: toInt(has(patch, 'progress')),
          pDone: patch.progress?.done ?? null,
          pTotal: patch.progress?.total ?? null,
          setCoverage: toInt(has(patch, 'coverageComplete')),
          coverage: toInt(patch.coverageComplete ?? false),
          setTls: toInt(has(patch, 'tls')),
          tls: patch.tls ? JSON.stringify(patch.tls) : null,
        },
      );
    });
  }

  /** `SyncState` for the contracts, including mutation counts and local coverage. */
  getState(accountId: AccountId): SyncState {
    const r = this.#ctx.get<Row>('SELECT * FROM sync_cursors WHERE account_id = ?', accountId);
    const counts = this.#ctx.get<{ pending: number; failed: number }>(
      `SELECT coalesce(sum(status IN ('queued','in_flight')), 0) AS pending,
              coalesce(sum(status = 'failed'), 0) AS failed
       FROM pending_mutations WHERE account_id = ?`,
      accountId,
    );
    const cov = this.#ctx.get<{ n: number; oldest: number | null }>(
      'SELECT count(*) AS n, min(received_at) AS oldest FROM messages WHERE account_id = ?',
      accountId,
    );
    const iso = (v: number | null | undefined) => (v === null || v === undefined ? null : toIso(v));
    return {
      phase: r?.phase ?? 'idle',
      lastSuccessAt: iso(r?.last_success_at),
      lastAttemptAt: iso(r?.last_attempt_at),
      nextRetryAt: iso(r?.next_retry_at),
      errorCategory: r?.error_category ?? null,
      errorMessage: r?.error_message ?? null,
      pendingMutations: counts?.pending ?? 0,
      failedMutations: counts?.failed ?? 0,
      progress:
        r && r.progress_done !== null ? { done: r.progress_done, total: r.progress_total } : null,
      coverage: {
        oldestSyncedAt: iso(cov?.oldest),
        complete: r?.coverage_complete === 1,
        messageCount: cov?.n ?? 0,
      },
      tls: r ? parseJson<TlsInfo | null>(r.tls_json, null) : null,
    };
  }
}
