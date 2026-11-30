import type {
  AccountId,
  ConversationDetail,
  ConversationId,
  ConversationPage,
  ConversationSummary,
  EmailAddress,
  MailboxId,
  Priority,
  ViewCounts,
  ViewId,
} from '@shm/contracts';
import type { Ctx } from '../context';
import { NotFoundError, StorageValidationError } from '../errors';
import { decodeCursor, encodeCursor, type Placement } from '../placement';
import {
  buildConversationSummaries,
  buildMessageSummaries,
  MESSAGE_SELECT,
  type MessageRow,
  SUMMARY_SELECT,
  type SummaryRow,
} from '../read';
import { fromIso, newId, parseJson, toInt } from '../util';

/** Optional account scope. When given, ids of another account behave as not found. */
export interface Scope {
  accountId?: AccountId | undefined;
}

export interface ListQuery {
  view?: ViewId | undefined;
  mailboxId?: MailboxId | undefined;
  accountId?: AccountId | undefined;
  unread?: boolean | undefined;
  starred?: boolean | undefined;
  hasAttachment?: boolean | undefined;
  priority?: Priority | undefined;
  /** ISO instant or epoch ms; filters on last_message_at (inclusive). */
  after?: string | number | undefined;
  /** ISO instant or epoch ms; filters on last_message_at (exclusive). */
  before?: string | number | undefined;
  cursor?: string | undefined;
  limit?: number | undefined;
}

const NOT_SNOOZED = '(s.wake_at IS NULL OR s.wake_at <= :now)';

/**
 * View predicates. Constant SQL selected by the `ViewId` enum, never built from input.
 * `c.n_inbox > 0` appears literally so the partial inbox indexes apply.
 */
const VIEW_SQL: Record<Exclude<ViewId, 'scheduled'>, string> = {
  inbox: `c.n_inbox > 0 AND ${NOT_SNOOZED}`,
  unread: `c.n_inbox > 0 AND ${NOT_SNOOZED} AND c.unread_count > 0`,
  priority: `c.n_inbox > 0 AND ${NOT_SNOOZED} AND cm.priority = 'high'`,
  pinned: `cm.pinned = 1 AND c.message_count > c.n_trash + c.n_junk`,
  snoozed: `s.wake_at > :now`,
  done: `c.n_archive > 0 AND c.n_inbox = 0 AND ${NOT_SNOOZED}`,
  drafts: `c.n_drafts > 0`,
  sent: `c.n_sent > 0`,
  junk: `c.n_junk > 0`,
  trash: `c.n_trash > 0`,
  all: `c.message_count > c.n_trash + c.n_junk`,
};

const MAILBOX_SQL = `c.id IN (SELECT m.conversation_id FROM message_mailboxes mm
  JOIN messages m ON m.id = mm.message_id WHERE mm.mailbox_id = :mailboxId)`;

const FILTER_SQL = `c.message_count > 0
  AND (:unread IS NULL OR (c.unread_count > 0) = :unread)
  AND (:starred IS NULL OR c.starred = :starred)
  AND (:hasAttachment IS NULL OR c.has_attachments = :hasAttachment)
  AND (:priority IS NULL OR coalesce(cm.priority, 'normal') = :priority)
  AND (:after IS NULL OR c.last_message_at >= :after)
  AND (:before IS NULL OR c.last_message_at < :before)
  AND (c.last_message_at, c.id) < (:curT, :curId)`;

const ORDER_SQL = 'ORDER BY c.last_message_at DESC, c.id DESC LIMIT :limit';

const listSqlCache = new Map<string, string>();
function listSql(selector: Exclude<ViewId, 'scheduled'> | 'mailbox', scoped: boolean): string {
  const key = `${selector}:${String(scoped)}`;
  let sql = listSqlCache.get(key);
  if (!sql) {
    const pred = selector === 'mailbox' ? MAILBOX_SQL : VIEW_SQL[selector];
    const acct = scoped ? 'AND c.account_id = :accountId' : '';
    sql = `${SUMMARY_SELECT} WHERE ${pred} ${acct} AND ${FILTER_SQL} ${ORDER_SQL}`;
    listSqlCache.set(key, sql);
  }
  return sql;
}

function toMs(v: string | number | undefined): number | null {
  if (v === undefined) return null;
  return typeof v === 'number' ? v : fromIso(v);
}

const boolParam = (b: boolean | undefined): number | null => (b === undefined ? null : toInt(b));

interface AggregateRow {
  unread: number;
  starred: number;
  has_attachments: number;
  placement: Placement;
  received_at: number;
  from_json: string | null;
  subject: string;
  snippet: string;
}

export class ConversationsRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  /* ------------------------------------------------------------- creation */

  create(accountId: AccountId, options: { threadKey?: string | null } = {}): ConversationId {
    const id = newId<ConversationId>();
    const now = this.#ctx.now();
    this.#ctx.run(
      `INSERT INTO conversations (id, account_id, provider_thread_key, created_at, updated_at)
       VALUES (?, ?, ?, ?, ?)`,
      id,
      accountId,
      options.threadKey ?? null,
      now,
      now,
    );
    return id;
  }

  findByThreadKey(accountId: AccountId, threadKey: string): ConversationId | null {
    const row = this.#ctx.get<{ id: string }>(
      'SELECT id FROM conversations WHERE account_id = ? AND provider_thread_key = ?',
      accountId,
      threadKey,
    );
    return row ? (row.id as ConversationId) : null;
  }

  /**
   * Conversations in `accountId` that contain a message whose RFC Message-ID is
   * in `rfcIds`, or that reply to one of them (In-Reply-To), or that retained a
   * tombstone for one of them. Oldest conversation first. For header-based
   * threading: pass the new message's own Message-ID, In-Reply-To and References.
   */
  findByMessageIds(accountId: AccountId, rfcIds: readonly string[]): ConversationId[] {
    const ids = [...new Set(rfcIds.filter((s) => typeof s === 'string' && s.length > 0))].slice(
      0,
      500,
    );
    if (ids.length === 0) return [];
    const json = JSON.stringify(ids);
    const rows = this.#ctx.all<{ id: string }>(
      `SELECT c.id FROM conversations c WHERE c.account_id = :a AND c.id IN (
         SELECT conversation_id FROM messages
           WHERE account_id = :a AND rfc_message_id IN (SELECT value FROM json_each(:ids))
         UNION SELECT conversation_id FROM messages
           WHERE account_id = :a AND in_reply_to IN (SELECT value FROM json_each(:ids))
         UNION SELECT conversation_id FROM message_tombstones
           WHERE account_id = :a AND rfc_message_id IN (SELECT value FROM json_each(:ids)))
       ORDER BY c.created_at, c.id`,
      { a: accountId, ids: json },
    );
    return rows.map((r) => r.id as ConversationId);
  }

  /** Account that owns a conversation, or null. */
  accountOf(id: ConversationId): AccountId | null {
    const row = this.#ctx.get<{ account_id: string }>(
      'SELECT account_id FROM conversations WHERE id = ?',
      id,
    );
    return row ? (row.account_id as AccountId) : null;
  }

  /** Throws NotFoundError unless the conversation exists in the scope. Returns its account. */
  requireInScope(id: ConversationId, scope: Scope = {}): AccountId {
    const acct = this.accountOf(id);
    if (!acct || (scope.accountId !== undefined && scope.accountId !== acct)) {
      throw new NotFoundError('conversation');
    }
    return acct;
  }

  /**
   * Merge `others` into `keep` (all must belong to `accountId`). Messages,
   * drafts, tombstones, pending-mutation links, pins, priority and snoozes move
   * to `keep`; the merged conversations are deleted.
   */
  merge(accountId: AccountId, keep: ConversationId, others: readonly ConversationId[]): void {
    this.#ctx.tx(() => {
      this.requireInScope(keep, { accountId });
      const keepThread = this.#ctx.get<{ k: string | null }>(
        'SELECT provider_thread_key AS k FROM conversations WHERE id = ?',
        keep,
      );
      for (const other of others) {
        if (other === keep) continue;
        this.requireInScope(other, { accountId });
        const otherThread = this.#ctx.get<{ k: string | null }>(
          'SELECT provider_thread_key AS k FROM conversations WHERE id = ?',
          other,
        );
        const now = this.#ctx.now();
        this.#ctx.run(
          'UPDATE messages SET conversation_id = ? WHERE conversation_id = ?',
          keep,
          other,
        );
        this.#ctx.run(
          'UPDATE drafts SET conversation_id = ? WHERE conversation_id = ?',
          keep,
          other,
        );
        this.#ctx.run(
          'UPDATE message_tombstones SET conversation_id = ? WHERE conversation_id = ?',
          keep,
          other,
        );
        this.#ctx.run(
          `INSERT OR IGNORE INTO pending_mutation_conversations (mutation_id, conversation_id)
           SELECT mutation_id, ? FROM pending_mutation_conversations WHERE conversation_id = ?`,
          keep,
          other,
        );
        // App metadata: pinned if either was; the stronger non-normal priority wins.
        const km = this.#meta(keep);
        const om = this.#meta(other);
        if (om) {
          const priority =
            km?.priority === 'high' || om.priority === 'high'
              ? 'high'
              : km && km.priority !== 'normal'
                ? km.priority
                : om.priority;
          this.#upsertMeta(keep, accountId, {
            pinned: Boolean(km?.pinned) || Boolean(om.pinned),
            priority: priority as Priority,
          });
        }
        const keepSnooze = this.#ctx.get<{ id: string }>(
          `SELECT id FROM snoozes WHERE conversation_id = ? AND state = 'active'`,
          keep,
        );
        if (keepSnooze) {
          this.#ctx.run(
            `UPDATE snoozes SET state = 'cancelled', updated_at = ?
             WHERE conversation_id = ? AND state = 'active'`,
            now,
            other,
          );
        }
        this.#ctx.run(
          'UPDATE snoozes SET conversation_id = ? WHERE conversation_id = ?',
          keep,
          other,
        );
        this.#ctx.run('DELETE FROM conversations WHERE id = ?', other);
        if (keepThread?.k === null && otherThread?.k) {
          this.#ctx.run(
            'UPDATE conversations SET provider_thread_key = ? WHERE id = ?',
            otherThread.k,
            keep,
          );
        }
      }
      this.#ctx.markDirty(keep);
    });
  }

  /* ------------------------------------------------------------ aggregates */

  /** Recompute denormalized aggregates. Called automatically before every commit for dirty conversations. */
  recompute(ids: readonly string[]): void {
    for (const id of ids) this.#recomputeOne(id);
  }

  #recomputeOne(id: string): void {
    const ctx = this.#ctx;
    const exists = ctx.get<{ id: string }>('SELECT id FROM conversations WHERE id = ?', id);
    if (!exists) return;
    const rows = ctx.all<AggregateRow>(
      `SELECT unread, starred, has_attachments, placement, received_at, from_json, subject, snippet
       FROM messages WHERE conversation_id = ? ORDER BY received_at, pk`,
      id,
    );
    if (rows.length === 0 && !this.#hasAppLocalData(id)) {
      ctx.run('DELETE FROM conversations WHERE id = ?', id);
      return;
    }
    const n: Record<Placement, number> = {
      inbox: 0,
      archive: 0,
      sent: 0,
      drafts: 0,
      trash: 0,
      junk: 0,
    };
    let unread = 0;
    let starred = 0;
    let hasAtt = 0;
    let last = 0;
    const participants = new Map<string, EmailAddress>();
    let subject = '';
    for (const r of rows) {
      n[r.placement]++;
      unread += r.unread;
      starred |= r.starred;
      hasAtt |= r.has_attachments;
      last = Math.max(last, r.received_at);
      if (!subject && r.subject) subject = r.subject;
      const from = parseJson<EmailAddress | null>(r.from_json, null);
      if (from?.address) {
        const k = from.address.toLowerCase();
        participants.delete(k);
        participants.set(k, from);
      }
    }
    const localDrafts =
      ctx.get<{ n: number }>(
        `SELECT count(*) AS n FROM drafts WHERE conversation_id = ? AND sync_state <> 'synced'`,
        id,
      )?.n ?? 0;
    const snippet = rows.at(-1)?.snippet ?? '';
    ctx.run(
      `UPDATE conversations SET
         subject = :subject, snippet = :snippet, participants_json = :participants,
         last_message_at = CASE WHEN :count > 0 THEN :last ELSE last_message_at END,
         message_count = :count, unread_count = :unread, draft_count = :drafts,
         has_attachments = :hasAtt, starred = :starred,
         n_inbox = :inbox, n_archive = :archive, n_sent = :sent, n_drafts = :nDrafts,
         n_trash = :trash, n_junk = :junk, updated_at = :now
       WHERE id = :id`,
      {
        id,
        subject,
        snippet,
        participants: JSON.stringify([...participants.values()].slice(-20)),
        last,
        count: rows.length,
        unread,
        drafts: n.drafts + localDrafts,
        hasAtt,
        starred,
        inbox: n.inbox,
        archive: n.archive,
        sent: n.sent,
        nDrafts: n.drafts,
        trash: n.trash,
        junk: n.junk,
        now: ctx.now(),
      },
    );
  }

  #hasAppLocalData(id: string): boolean {
    const row = this.#ctx.get<{ keep: number }>(
      `SELECT (
         EXISTS (SELECT 1 FROM conversation_meta WHERE conversation_id = :id
                 AND (pinned = 1 OR priority <> 'normal'))
         OR EXISTS (SELECT 1 FROM snoozes WHERE conversation_id = :id AND state = 'active')
         OR EXISTS (SELECT 1 FROM drafts WHERE conversation_id = :id)
         OR EXISTS (SELECT 1 FROM pending_mutation_conversations pmc
                    JOIN pending_mutations pm ON pm.id = pmc.mutation_id
                    WHERE pmc.conversation_id = :id AND pm.status <> 'applied')
       ) AS keep`,
      { id },
    );
    return row?.keep === 1;
  }

  /* --------------------------------------------------------------- reading */

  get(id: ConversationId, scope: Scope = {}): ConversationSummary | null {
    const row = this.#ctx.get<SummaryRow>(`${SUMMARY_SELECT} WHERE c.id = ?`, id);
    if (!row || row.message_count === 0) return null;
    if (scope.accountId !== undefined && row.account_id !== scope.accountId) return null;
    return buildConversationSummaries(this.#ctx, [row], this.#ctx.now())[0] ?? null;
  }

  /** Conversation with its messages, oldest first. */
  getDetail(id: ConversationId, scope: Scope = {}): ConversationDetail | null {
    const conversation = this.get(id, scope);
    if (!conversation) return null;
    const rows = this.#ctx.all<MessageRow>(
      `${MESSAGE_SELECT} WHERE m.conversation_id = ? ORDER BY m.received_at, m.pk`,
      id,
    );
    return { conversation, messages: buildMessageSummaries(this.#ctx, rows) };
  }

  /**
   * One page of a unified view or a mailbox, keyset-paginated on
   * (last_message_at DESC, id DESC). `scheduled` is served from the outbox, so
   * it returns an empty conversation page.
   */
  list(q: ListQuery): ConversationPage {
    const hasView = q.view !== undefined;
    const hasMailbox = q.mailboxId !== undefined;
    if (hasView === hasMailbox) {
      throw new StorageValidationError('exactly one of view or mailboxId is required');
    }
    if (q.view === 'scheduled') return { items: [], nextCursor: null };
    const requested = q.limit !== undefined && Number.isFinite(q.limit) ? Math.trunc(q.limit) : 50;
    const limit = Math.min(Math.max(requested, 1), 200);
    if (q.mailboxId !== undefined) {
      const mb = this.#ctx.get<{ account_id: string }>(
        'SELECT account_id FROM mailboxes WHERE id = ?',
        q.mailboxId,
      );
      if (!mb || (q.accountId !== undefined && mb.account_id !== q.accountId)) {
        throw new NotFoundError('mailbox');
      }
    }
    const cur = decodeCursor(q.cursor);
    const now = this.#ctx.now();
    const sql = listSql(q.view ?? 'mailbox', q.accountId !== undefined);
    const rows = this.#ctx.all<SummaryRow>(sql, {
      now,
      mailboxId: q.mailboxId ?? null,
      accountId: q.accountId ?? null,
      unread: boolParam(q.unread),
      starred: boolParam(q.starred),
      hasAttachment: boolParam(q.hasAttachment),
      priority: q.priority ?? null,
      after: toMs(q.after),
      before: toMs(q.before),
      curT: cur.t,
      curId: cur.id,
      limit: limit + 1,
    });
    const page = rows.slice(0, limit);
    const lastRow = page.at(-1);
    return {
      items: buildConversationSummaries(this.#ctx, page, now),
      nextCursor:
        rows.length > limit && lastRow
          ? encodeCursor({ t: lastRow.last_message_at, id: lastRow.id })
          : null,
    };
  }

  /**
   * `unified`: number of conversations with unread mail in each view
   * (`scheduled`: number of outbox items not yet handed to the provider).
   * `accounts`: unread inbox conversations per account (every account listed).
   */
  counts(): ViewCounts {
    const now = this.#ctx.now();
    const rows = this.#ctx.all<Record<string, number> & { account_id: string }>(
      `SELECT c.account_id AS account_id,
         coalesce(sum(${VIEW_SQL.inbox}), 0) AS inbox,
         coalesce(sum(${VIEW_SQL.priority}), 0) AS priority,
         coalesce(sum(${VIEW_SQL.pinned}), 0) AS pinned,
         coalesce(sum(${VIEW_SQL.snoozed}), 0) AS snoozed,
         coalesce(sum(${VIEW_SQL.done}), 0) AS done,
         coalesce(sum(${VIEW_SQL.drafts}), 0) AS drafts,
         coalesce(sum(${VIEW_SQL.sent}), 0) AS sent,
         coalesce(sum(${VIEW_SQL.junk}), 0) AS junk,
         coalesce(sum(${VIEW_SQL.trash}), 0) AS trash,
         coalesce(sum(${VIEW_SQL.all}), 0) AS "all"
       FROM conversations c
       LEFT JOIN conversation_meta cm ON cm.conversation_id = c.id
       LEFT JOIN snoozes s ON s.conversation_id = c.id AND s.state = 'active'
       WHERE c.unread_count > 0 AND c.message_count > 0
       GROUP BY c.account_id`,
      { now },
    );
    const views = [
      'inbox',
      'priority',
      'pinned',
      'snoozed',
      'done',
      'drafts',
      'sent',
      'junk',
      'trash',
      'all',
    ] as const;
    const unified: Partial<Record<ViewId, number>> = {};
    for (const v of views) unified[v] = 0;
    const accounts: Record<string, number> = {};
    for (const a of this.#ctx.all<{ id: string }>('SELECT id FROM accounts ORDER BY created_at')) {
      accounts[a.id] = 0;
    }
    for (const r of rows) {
      for (const v of views) unified[v] = (unified[v] ?? 0) + (r[v] ?? 0);
      accounts[r.account_id] = r.inbox ?? 0;
    }
    unified.unread = unified.inbox ?? 0;
    unified.scheduled =
      this.#ctx.get<{ n: number }>(
        `SELECT count(*) AS n FROM send_jobs WHERE status IN ('undo_window','scheduled')`,
      )?.n ?? 0;
    return { unified, accounts };
  }

  /* --------------------------------------------------------- app metadata */

  #meta(id: string): { pinned: number; priority: string } | undefined {
    return this.#ctx.get<{ pinned: number; priority: string }>(
      'SELECT pinned, priority FROM conversation_meta WHERE conversation_id = ?',
      id,
    );
  }

  #upsertMeta(
    id: string,
    accountId: string,
    patch: { pinned?: boolean; priority?: Priority },
  ): void {
    const cur = this.#meta(id);
    this.#ctx.run(
      `INSERT INTO conversation_meta (conversation_id, account_id, pinned, priority, updated_at)
       VALUES (:id, :acct, :pinned, :priority, :now)
       ON CONFLICT (conversation_id) DO UPDATE SET
         pinned = excluded.pinned, priority = excluded.priority, updated_at = excluded.updated_at`,
      {
        id,
        acct: accountId,
        pinned: toInt(patch.pinned ?? Boolean(cur?.pinned)),
        priority: patch.priority ?? cur?.priority ?? 'normal',
        now: this.#ctx.now(),
      },
    );
  }

  /** App-only pin. */
  setPinned(id: ConversationId, pinned: boolean, scope: Scope = {}): void {
    this.#ctx.tx(() => {
      const acct = this.requireInScope(id, scope);
      this.#upsertMeta(id, acct, { pinned });
      this.#ctx.markDirty(id);
    });
  }

  /** App-only priority. */
  setPriority(id: ConversationId, priority: Priority, scope: Scope = {}): void {
    this.#ctx.tx(() => {
      const acct = this.requireInScope(id, scope);
      this.#upsertMeta(id, acct, { priority });
      this.#ctx.markDirty(id);
    });
  }
}
