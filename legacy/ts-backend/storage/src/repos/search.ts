import type { AccountId, ConversationPage } from '@shm/contracts';
import type { Ctx } from '../context';
import { decodeCursor, encodeCursor } from '../placement';
import { buildConversationSummaries, SUMMARY_SELECT, type SummaryRow } from '../read';
import { nullableBool, toIso } from '../util';
import type { MessagesRepo } from './messages';

/**
 * Structured search produced from the owner's query string by mail-core's
 * query parser. Same structural type as defined there.
 */
export interface SearchFilter {
  /** Free-text terms and quoted phrases (AND), matched against subject, sender, recipients, body. */
  text: string[];
  /** Each entry must match (AND). */
  from: string[];
  to: string[];
  subject: string[];
  hasAttachment: boolean | null;
  unread: boolean | null;
  starred: boolean | null;
  /** Null searches everything except trash and junk. */
  placement: 'inbox' | 'archive' | 'sent' | 'drafts' | 'trash' | 'junk' | null;
  /** Epoch ms on received time. `after` inclusive, `before` exclusive. */
  after: number | null;
  before: number | null;
}

export interface SearchOptions {
  accountId?: AccountId | undefined;
  cursor?: string | undefined;
  limit: number;
}

export interface SearchCoverage {
  messageCount: number;
  bodiesIndexed: number;
  /** Received time of the oldest locally held (and therefore indexed) message. */
  oldestIndexedAt: string | null;
  /** True only when every account reports complete history coverage. */
  complete: boolean;
}

const MAX_TERM_CHARS = 200;
const MAX_TERMS = 32;

/**
 * Turn one user term into a safely quoted FTS5 string. FTS5 syntax inside a
 * double-quoted string is inert (operators, `*`, `:`, `NEAR(`, parentheses are
 * plain characters there); embedded quotes are doubled. Terms with no letter
 * or digit cannot match a token and yield null.
 */
export function quoteFtsTerm(term: string): string | null {
  const t = Array.from(term.normalize('NFC'), (ch) => {
    const c = ch.codePointAt(0) ?? 0;
    return c < 0x20 || c === 0x7f ? ' ' : ch; // control characters become spaces
  })
    .join('')
    .trim()
    .slice(0, MAX_TERM_CHARS);
  if (!/[\p{L}\p{N}]/u.test(t)) return null;
  return `"${t.replace(/"/g, '""')}"`;
}

/**
 * Build the MATCH expression. Returns `null` when there is nothing to match
 * on, or `false` when a required field term can never match.
 */
export function buildMatchExpression(filter: SearchFilter): string | null | false {
  const parts: string[] = [];
  for (const t of filter.text.slice(0, MAX_TERMS)) {
    const q = quoteFtsTerm(t);
    if (q) parts.push(q); // free-text punctuation-only terms are ignored
  }
  const fields: Array<[string, string[]]> = [
    ['sender', filter.from],
    ['recipients', filter.to],
    ['subject', filter.subject],
  ];
  for (const [column, terms] of fields) {
    for (const t of terms.slice(0, MAX_TERMS)) {
      const q = quoteFtsTerm(t);
      if (!q) return false;
      parts.push(`${column} : ${q}`);
    }
  }
  return parts.length === 0 ? null : parts.join(' AND ');
}

const MESSAGE_FILTERS = `
  AND (:acct IS NULL OR m.account_id = :acct)
  AND (:hasAtt IS NULL OR m.has_attachments = :hasAtt)
  AND (:unread IS NULL OR m.unread = :unread)
  AND (:starred IS NULL OR m.starred = :starred)
  AND (CASE WHEN :placement IS NULL THEN m.placement NOT IN ('trash','junk')
            ELSE m.placement = :placement END)
  AND (:after IS NULL OR m.received_at >= :after)
  AND (:before IS NULL OR m.received_at < :before)`;

const OUTER = `AND c.message_count > 0 AND (:acct IS NULL OR c.account_id = :acct)
  AND (c.last_message_at, c.id) < (:curT, :curId)
  ORDER BY c.last_message_at DESC, c.id DESC LIMIT :limit`;

const FTS_ROWIDS = 'SELECT rowid FROM messages_fts WHERE messages_fts MATCH :match';

/**
 * Two plans with the same results, chosen by how many messages the FTS
 * expression matches:
 * - few matches: collect the matching conversations first (`IN`), cost grows
 *   with the number of matches;
 * - many matches, or no text at all: walk conversations newest first and probe
 *   each with `EXISTS`, stopping after one page, cost grows with how far the
 *   walk has to go.
 */
const SQL_FTS_COLLECT = `${SUMMARY_SELECT} WHERE c.id IN (
  SELECT m.conversation_id FROM messages m
  WHERE m.pk IN (${FTS_ROWIDS}) ${MESSAGE_FILTERS})
  ${OUTER}`;

const SQL_FTS_WALK = `${SUMMARY_SELECT} WHERE EXISTS (
  SELECT 1 FROM messages m WHERE m.conversation_id = c.id
  AND m.pk IN (${FTS_ROWIDS}) ${MESSAGE_FILTERS})
  ${OUTER}`;

const SQL_PLAIN_WALK = `${SUMMARY_SELECT} WHERE EXISTS (
  SELECT 1 FROM messages m WHERE m.conversation_id = c.id ${MESSAGE_FILTERS})
  ${OUTER}`;

const SQL_COUNT_MATCHES = `SELECT count(*) AS n FROM (${FTS_ROWIDS} LIMIT :cap)`;

/** Above this many matching messages the walking plan is faster. */
const COLLECT_THRESHOLD = 2000;

export class SearchRepo {
  readonly #ctx: Ctx;
  readonly #messages: MessagesRepo;

  constructor(ctx: Ctx, messages: MessagesRepo) {
    this.#ctx = ctx;
    this.#messages = messages;
  }

  /**
   * Conversations containing at least one message that matches every part of
   * the filter, keyset-paginated like the conversation lists. Search covers
   * only mail held locally (see `coverage`).
   */
  search(filter: SearchFilter, options: SearchOptions): ConversationPage {
    const requested = Number.isFinite(options.limit) ? Math.trunc(options.limit) : 30;
    const limit = Math.min(Math.max(requested, 1), 200);
    const match = buildMatchExpression(filter);
    if (match === false) return { items: [], nextCursor: null };
    const cur = decodeCursor(options.cursor);
    const params = {
      match,
      acct: options.accountId ?? null,
      hasAtt: nullableBool(filter.hasAttachment),
      unread: nullableBool(filter.unread),
      starred: nullableBool(filter.starred),
      placement: filter.placement,
      after: filter.after,
      before: filter.before,
      curT: cur.t,
      curId: cur.id,
      limit: limit + 1,
    };
    let sql = SQL_PLAIN_WALK;
    if (match !== null) {
      const n =
        this.#ctx.get<{ n: number }>(SQL_COUNT_MATCHES, { match, cap: COLLECT_THRESHOLD })?.n ?? 0;
      if (n === 0) return { items: [], nextCursor: null };
      sql = n < COLLECT_THRESHOLD ? SQL_FTS_COLLECT : SQL_FTS_WALK;
    }
    const rows = this.#ctx.all<SummaryRow>(sql, params);
    const page = rows.slice(0, limit);
    const last = page.at(-1);
    return {
      items: buildConversationSummaries(this.#ctx, page, this.#ctx.now()),
      nextCursor:
        rows.length > limit && last ? encodeCursor({ t: last.last_message_at, id: last.id }) : null,
    };
  }

  coverage(accountId?: AccountId): SearchCoverage {
    const r = this.#ctx.get<{ n: number; b: number | null; oldest: number | null }>(
      `SELECT count(*) AS n, sum(body_indexed) AS b, min(received_at) AS oldest
       FROM messages WHERE (:acct IS NULL OR account_id = :acct)`,
      { acct: accountId ?? null },
    );
    const incomplete = this.#ctx.get<{ n: number }>(
      `SELECT count(*) AS n FROM sync_cursors WHERE coverage_complete = 0
       AND (:acct IS NULL OR account_id = :acct)`,
      { acct: accountId ?? null },
    );
    return {
      messageCount: r?.n ?? 0,
      bodiesIndexed: r?.b ?? 0,
      oldestIndexedAt: r?.oldest === null || r?.oldest === undefined ? null : toIso(r.oldest),
      complete: (incomplete?.n ?? 0) === 0,
    };
  }

  /**
   * Rebuild the whole full-text index from stored messages and bodies, in
   * batches of `batchSize` messages per transaction. Search results are
   * incomplete until it finishes. Returns the number of messages indexed.
   */
  rebuildIndex(batchSize = 2000): number {
    this.#ctx.tx(() =>
      this.#ctx.run(`INSERT INTO messages_fts (messages_fts) VALUES ('delete-all')`),
    );
    let last = 0;
    let total = 0;
    for (;;) {
      const pks = this.#ctx
        .all<{ pk: number }>(
          'SELECT pk FROM messages WHERE pk > ? ORDER BY pk LIMIT ?',
          last,
          batchSize,
        )
        .map((r) => r.pk);
      if (pks.length === 0) break;
      this.#ctx.tx(() => {
        for (const pk of pks) this.#messages.reindexByPk(pk);
      });
      total += pks.length;
      last = pks[pks.length - 1] ?? last;
    }
    this.#ctx.tx(() =>
      this.#ctx.run(`INSERT INTO messages_fts (messages_fts) VALUES ('optimize')`),
    );
    return total;
  }
}
