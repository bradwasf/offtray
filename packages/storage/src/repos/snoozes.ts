import type { AccountId, ConversationId } from '@shm/contracts';
import type { Ctx } from '../context';
import { StorageValidationError } from '../errors';
import { newId } from '../util';
import type { ConversationsRepo, Scope } from './conversations';

export interface Snooze {
  id: string;
  conversationId: ConversationId;
  accountId: AccountId;
  /** Wake time, epoch ms UTC. */
  wakeAt: number;
  /** IANA timezone the owner snoozed in (for display and preset rules). */
  timezone: string;
  state: 'active' | 'woken' | 'cancelled';
  createdAt: number;
}

interface Row {
  id: string;
  conversation_id: string;
  account_id: string;
  wake_at: number;
  timezone: string;
  state: Snooze['state'];
  created_at: number;
}

const toSnooze = (r: Row): Snooze => ({
  id: r.id,
  conversationId: r.conversation_id as ConversationId,
  accountId: r.account_id as AccountId,
  wakeAt: r.wake_at,
  timezone: r.timezone,
  state: r.state,
  createdAt: r.created_at,
});

/**
 * App-only snoozes. A conversation is "snoozed" while it has an active snooze
 * whose wake time is in the future; an overdue snooze no longer hides it even
 * before the waker marks it woken, so a restart can never lose a wake-up.
 */
export class SnoozesRepo {
  readonly #ctx: Ctx;
  readonly #conversations: ConversationsRepo;

  constructor(ctx: Ctx, conversations: ConversationsRepo) {
    this.#ctx = ctx;
    this.#conversations = conversations;
  }

  /** Snooze (or re-snooze) a conversation. Any previous active snooze is cancelled. */
  snooze(
    conversationId: ConversationId,
    wakeAt: number,
    timezone: string,
    scope: Scope = {},
  ): Snooze {
    if (!Number.isSafeInteger(wakeAt)) throw new StorageValidationError('invalid wake time');
    if (!timezone || timezone.length > 64) throw new StorageValidationError('invalid timezone');
    return this.#ctx.tx(() => {
      const accountId = this.#conversations.requireInScope(conversationId, scope);
      const now = this.#ctx.now();
      this.#ctx.run(
        `UPDATE snoozes SET state = 'cancelled', updated_at = ? WHERE conversation_id = ? AND state = 'active'`,
        now,
        conversationId,
      );
      const id = newId<string>();
      this.#ctx.run(
        `INSERT INTO snoozes (id, conversation_id, account_id, wake_at, timezone, state, created_at, updated_at)
         VALUES (?, ?, ?, ?, ?, 'active', ?, ?)`,
        id,
        conversationId,
        accountId,
        wakeAt,
        timezone,
        now,
        now,
      );
      this.#ctx.markDirty(conversationId);
      return toSnooze(this.#ctx.get<Row>('SELECT * FROM snoozes WHERE id = ?', id) as Row);
    });
  }

  /** Cancel the active snooze of a conversation. Returns false if there was none. */
  cancel(conversationId: ConversationId, scope: Scope = {}): boolean {
    return this.#ctx.tx(() => {
      this.#conversations.requireInScope(conversationId, scope);
      const r = this.#ctx.run(
        `UPDATE snoozes SET state = 'cancelled', updated_at = ? WHERE conversation_id = ? AND state = 'active'`,
        this.#ctx.now(),
        conversationId,
      );
      this.#ctx.markDirty(conversationId);
      return r.changes > 0;
    });
  }

  /** Active snoozes whose wake time has passed (including ones that came due while the server was down). */
  listDue(now = this.#ctx.now()): Snooze[] {
    return this.#ctx
      .all<Row>(
        `SELECT * FROM snoozes WHERE state = 'active' AND wake_at <= ? ORDER BY wake_at, id`,
        now,
      )
      .map(toSnooze);
  }

  /** Mark a due snooze as woken. Returns false if it was no longer active. */
  markWoken(id: string): boolean {
    return this.#ctx.tx(() => {
      const row = this.#ctx.get<Row>(`SELECT * FROM snoozes WHERE id = ? AND state = 'active'`, id);
      if (!row) return false;
      this.#ctx.run(
        `UPDATE snoozes SET state = 'woken', updated_at = ? WHERE id = ?`,
        this.#ctx.now(),
        id,
      );
      this.#ctx.markDirty(row.conversation_id);
      return true;
    });
  }

  active(conversationId: ConversationId): Snooze | null {
    const r = this.#ctx.get<Row>(
      `SELECT * FROM snoozes WHERE conversation_id = ? AND state = 'active'`,
      conversationId,
    );
    return r ? toSnooze(r) : null;
  }

  listActive(accountId?: AccountId): Snooze[] {
    return this.#ctx
      .all<Row>(
        `SELECT * FROM snoozes WHERE state = 'active' AND (:acct IS NULL OR account_id = :acct)
         ORDER BY wake_at, id`,
        { acct: accountId ?? null },
      )
      .map(toSnooze);
  }
}
