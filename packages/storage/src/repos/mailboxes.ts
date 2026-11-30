import type { AccountId, Mailbox, MailboxId, MailboxRole, ProviderMailbox } from '@shm/contracts';
import type { Ctx } from '../context';
import { PLACEMENT_SQL } from '../placement';
import { newId, parseJson, toBool, toInt } from '../util';
import type { Scope } from './conversations';
import type { MessagesRepo } from './messages';

interface MailboxRow {
  id: string;
  account_id: string;
  provider_key: string;
  kind: 'folder' | 'label';
  role: MailboxRole | null;
  name: string;
  path_json: string;
  parent_id: string | null;
  selectable: number;
  unread_count: number;
  total_count: number;
}

const SELECT = `SELECT mb.id, mb.account_id, mb.provider_key, mb.kind, mb.role, mb.name, mb.path_json,
  p.id AS parent_id, mb.selectable, mb.unread_count, mb.total_count
FROM mailboxes mb
LEFT JOIN mailboxes p ON p.account_id = mb.account_id AND p.provider_key = mb.parent_key`;

const toMailbox = (r: MailboxRow): Mailbox => ({
  id: r.id as MailboxId,
  accountId: r.account_id as AccountId,
  kind: r.kind,
  role: r.role,
  name: r.name,
  path: parseJson<string[]>(r.path_json, []),
  parentId: r.parent_id as MailboxId | null,
  selectable: toBool(r.selectable),
  unreadCount: Math.max(0, r.unread_count),
  totalCount: Math.max(0, r.total_count),
});

export class MailboxesRepo {
  readonly #ctx: Ctx;
  readonly #messages: MessagesRepo;

  constructor(ctx: Ctx, messages: MessagesRepo) {
    this.#ctx = ctx;
    this.#messages = messages;
  }

  /** Create or update by provider key. A role change recomputes the placement of every member. */
  upsert(accountId: AccountId, m: ProviderMailbox): MailboxId {
    return this.#ctx.tx(() => {
      const existing = this.#ctx.get<{ id: string; role: string | null }>(
        'SELECT id, role FROM mailboxes WHERE account_id = ? AND provider_key = ?',
        accountId,
        m.key,
      );
      if (existing) {
        this.#ctx.run(
          `UPDATE mailboxes SET kind = ?, role = ?, name = ?, path_json = ?, parent_key = ?, selectable = ?
           WHERE id = ?`,
          m.kind,
          m.role,
          m.name,
          JSON.stringify(m.path),
          m.parentKey,
          toInt(m.selectable),
          existing.id,
        );
        if (existing.role !== m.role) this.#recomputeMembers(existing.id);
        return existing.id as MailboxId;
      }
      const id = newId<MailboxId>();
      this.#ctx.run(
        `INSERT INTO mailboxes (id, account_id, provider_key, kind, role, name, path_json, parent_key, selectable)
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
        id,
        accountId,
        m.key,
        m.kind,
        m.role,
        m.name,
        JSON.stringify(m.path),
        m.parentKey,
        toInt(m.selectable),
      );
      return id;
    });
  }

  #recomputeMembers(mailboxId: string): void {
    const rows = this.#ctx.all<{ id: string; conversation_id: string }>(
      `SELECT m.id, m.conversation_id FROM message_mailboxes mm JOIN messages m ON m.id = mm.message_id
       WHERE mm.mailbox_id = ?`,
      mailboxId,
    );
    for (const r of rows) {
      this.#ctx.run(PLACEMENT_SQL, r.id);
      this.#ctx.markDirty(r.conversation_id);
    }
  }

  /**
   * The mailbox no longer exists. For a folder, its message copies are gone
   * with it and are removed; for a label, only the memberships go.
   */
  remove(accountId: AccountId, key: string): boolean {
    return this.#ctx.tx(() => {
      const mb = this.#find(accountId, key);
      if (!mb) return false;
      this.#dropLocations(mb);
      this.#ctx.run('DELETE FROM mailboxes WHERE id = ?', mb.id);
      return true;
    });
  }

  /**
   * IMAP UIDVALIDITY reset: every message key previously reported for this
   * mailbox is invalid. Folder copies are removed (their RFC Message-IDs are
   * tombstoned so re-synced copies rejoin their conversation); label
   * memberships are dropped. App-local data is preserved: conversations with
   * drafts, pins, priority, snoozes or pending mutations are retained even if
   * they become empty, and drafts and mutations themselves are untouched.
   * The mailbox row stays. Returns the number of messages removed.
   */
  dropAllLocations(accountId: AccountId, key: string): number {
    return this.#ctx.tx(() => {
      const mb = this.#find(accountId, key);
      return mb ? this.#dropLocations(mb) : 0;
    });
  }

  #dropLocations(mb: { id: string; kind: string }): number {
    if (mb.kind === 'folder') return this.#messages.removeAllInMailbox(mb.id);
    const rows = this.#ctx.all<{ id: string; conversation_id: string }>(
      `SELECT m.id, m.conversation_id FROM message_mailboxes mm JOIN messages m ON m.id = mm.message_id
       WHERE mm.mailbox_id = ?`,
      mb.id,
    );
    this.#ctx.run('DELETE FROM message_mailboxes WHERE mailbox_id = ?', mb.id);
    for (const r of rows) {
      this.#ctx.run(PLACEMENT_SQL, r.id);
      this.#ctx.markDirty(r.conversation_id);
    }
    return 0;
  }

  #find(accountId: AccountId, key: string): { id: string; kind: string } | undefined {
    return this.#ctx.get<{ id: string; kind: string }>(
      'SELECT id, kind FROM mailboxes WHERE account_id = ? AND provider_key = ?',
      accountId,
      key,
    );
  }

  idByKey(accountId: AccountId, key: string): MailboxId | null {
    return (this.#find(accountId, key)?.id as MailboxId | undefined) ?? null;
  }

  keyOf(id: MailboxId, scope: Scope = {}): { accountId: AccountId; key: string } | null {
    const r = this.#ctx.get<{ account_id: string; provider_key: string }>(
      'SELECT account_id, provider_key FROM mailboxes WHERE id = ?',
      id,
    );
    if (!r || (scope.accountId !== undefined && r.account_id !== scope.accountId)) return null;
    return { accountId: r.account_id as AccountId, key: r.provider_key };
  }

  get(id: MailboxId, scope: Scope = {}): Mailbox | null {
    const r = this.#ctx.get<MailboxRow>(`${SELECT} WHERE mb.id = ?`, id);
    if (!r || (scope.accountId !== undefined && r.account_id !== scope.accountId)) return null;
    return toMailbox(r);
  }

  /** Mailboxes of one account, or of every account. */
  list(accountId?: AccountId): Mailbox[] {
    const rows =
      accountId === undefined
        ? this.#ctx.all<MailboxRow>(`${SELECT} ORDER BY mb.account_id, mb.path_json, mb.id`)
        : this.#ctx.all<MailboxRow>(
            `${SELECT} WHERE mb.account_id = ? ORDER BY mb.path_json, mb.id`,
            accountId,
          );
    return rows.map(toMailbox);
  }

  /** The mailbox holding a role in an account (first match), e.g. the archive folder. */
  byRole(accountId: AccountId, role: MailboxRole): Mailbox | null {
    const r = this.#ctx.get<MailboxRow>(
      `${SELECT} WHERE mb.account_id = ? AND mb.role = ? ORDER BY mb.id LIMIT 1`,
      accountId,
      role,
    );
    return r ? toMailbox(r) : null;
  }
}
