import type { AccountId, ConversationId, MailboxRole, ViewId } from '@shm/contracts';
import { describe, expect, it } from 'vitest';
import { NotFoundError, placementForRoles, type Store, StorageValidationError } from '../src';
import { foldersAccount, labelsAccount, msg, openTestStore } from './helpers';

describe('placementForRoles', () => {
  const cases: Array<[Array<MailboxRole | null>, string]> = [
    [['trash', 'inbox', 'junk', 'drafts', 'sent'], 'trash'],
    [['junk', 'inbox', 'drafts'], 'junk'],
    [['drafts', 'inbox', 'sent'], 'drafts'],
    [['inbox', 'sent', 'archive'], 'inbox'],
    [['sent', 'archive'], 'sent'],
    [['archive'], 'archive'],
    [[null], 'archive'],
    [['all', 'starred', 'important'], 'archive'],
    [[], 'archive'],
  ];
  it.each(cases)('%j -> %s', (roles, expected) => {
    expect(placementForRoles(roles)).toBe(expected);
  });
});

interface World {
  store: Store;
  a: AccountId;
  b: AccountId;
  c: Record<string, ConversationId>;
  advance: (ms: number) => void;
  now: () => number;
}

function world(): World {
  const { store, clock } = openTestStore();
  const a = labelsAccount(store, 'alpha');
  const b = foldersAccount(store, 'beta');
  const c: Record<string, ConversationId> = {};
  const unreadFlags = { seen: false, flagged: false, answered: false, draft: false };
  const readFlags = { ...unreadFlags, seen: true };
  const one = (
    name: string,
    acct: AccountId,
    mailboxKeys: string[],
    flags = readFlags,
    extra: Partial<Parameters<typeof msg>[0]> = {},
  ) => {
    c[name] = store.messages.upsert(
      acct,
      msg({ key: name, mailboxKeys, flags, ...extra }),
    ).conversationId;
  };
  one('A1', a, ['INBOX'], unreadFlags);
  one('A2', a, [], readFlags);
  one('A3', a, ['INBOX', 'TRASH'], unreadFlags);
  one('A4', a, ['JUNK'], unreadFlags);
  one('A5', a, ['SENT']);
  one('A6', a, ['DRAFTS']);
  one('A7', a, ['INBOX'], unreadFlags);
  one('A8', a, ['INBOX'], unreadFlags);
  one('A9', a, ['TRASH']);
  one('A10', a, ['Label_work']);
  one('A11', a, ['INBOX', 'STARRED'], { ...readFlags, flagged: true });
  one('B1', b, ['INBOX'], unreadFlags);
  one('B2', b, ['Archive'], unreadFlags);
  one('B3', b, ['Projects']);
  one('B4', b, ['Junk']);
  store.conversations.setPriority(c.A7 as ConversationId, 'high');
  store.snoozes.snooze(c.A8 as ConversationId, clock.now() + 3600_000, 'Europe/Berlin');
  store.conversations.setPinned(c.A9 as ConversationId, true);
  store.conversations.setPinned(c.A10 as ConversationId, true);
  return { store, a, b, c, advance: clock.advance, now: clock.now };
}

function names(w: World, ids: ConversationId[]): string[] {
  const rev = new Map(Object.entries(w.c).map(([k, v]) => [v, k]));
  return ids.map((id) => rev.get(id) ?? id).sort();
}

function view(w: World, v: ViewId, accountId?: AccountId): string[] {
  return names(
    w,
    w.store.conversations.list({ view: v, accountId, limit: 200 }).items.map((i) => i.id),
  );
}

describe('views', () => {
  it('each unified view matches its definition', () => {
    const w = world();
    expect(view(w, 'inbox')).toEqual(['A1', 'A11', 'A7', 'B1']);
    expect(view(w, 'unread')).toEqual(['A1', 'A7', 'B1']);
    expect(view(w, 'priority')).toEqual(['A7']);
    expect(view(w, 'pinned')).toEqual(['A10']);
    expect(view(w, 'snoozed')).toEqual(['A8']);
    expect(view(w, 'done')).toEqual(['A10', 'A2', 'B2', 'B3']);
    expect(view(w, 'sent')).toEqual(['A5']);
    expect(view(w, 'drafts')).toEqual(['A6']);
    expect(view(w, 'trash')).toEqual(['A3', 'A9']);
    expect(view(w, 'junk')).toEqual(['A4', 'B4']);
    expect(view(w, 'all')).toEqual(
      ['A1', 'A10', 'A11', 'A2', 'A5', 'A6', 'A7', 'A8', 'B1', 'B2', 'B3'].sort(),
    );
    expect(w.store.conversations.list({ view: 'scheduled' })).toEqual({
      items: [],
      nextCursor: null,
    });
  });

  it('narrowing by account never leaks the other account', () => {
    const w = world();
    expect(view(w, 'inbox', w.b)).toEqual(['B1']);
    expect(view(w, 'junk', w.a)).toEqual(['A4']);
    expect(view(w, 'all', w.b)).toEqual(['B1', 'B2', 'B3']);
    for (const v of ['inbox', 'done', 'all', 'trash', 'junk', 'pinned', 'snoozed'] as const) {
      for (const item of w.store.conversations.list({ view: v, accountId: w.a, limit: 200 })
        .items) {
        expect(item.accountId).toBe(w.a);
      }
    }
  });

  it('a snooze hides from inbox until it is due, even before the waker runs', () => {
    const w = world();
    expect(view(w, 'inbox')).not.toContain('A8');
    w.advance(3600_000);
    expect(view(w, 'inbox')).toContain('A8');
    expect(view(w, 'snoozed')).toEqual([]);
  });

  it('lists a mailbox, and scoped lookups reject ids of another account', () => {
    const w = world();
    const projects = w.store.mailboxes.idByKey(w.b, 'Projects');
    if (!projects) throw new Error('missing mailbox');
    expect(
      names(
        w,
        w.store.conversations.list({ mailboxId: projects }).items.map((i) => i.id),
      ),
    ).toEqual(['B3']);
    expect(() => w.store.conversations.list({ mailboxId: projects, accountId: w.a })).toThrow(
      NotFoundError,
    );
    expect(w.store.conversations.get(w.c.B1 as ConversationId, { accountId: w.a })).toBeNull();
    expect(
      w.store.conversations.getDetail(w.c.B1 as ConversationId, { accountId: w.a }),
    ).toBeNull();
    expect(w.store.conversations.get(w.c.B1 as ConversationId, { accountId: w.b })?.accountId).toBe(
      w.b,
    );
    expect(() =>
      w.store.conversations.setPinned(w.c.B1 as ConversationId, true, { accountId: w.a }),
    ).toThrow(NotFoundError);
    const msgId = w.store.messages.idByKey(w.b, 'B1');
    if (!msgId) throw new Error('missing message');
    expect(w.store.messages.get(msgId, { accountId: w.a })).toBeNull();
    expect(w.store.messages.getBody(msgId, { accountId: w.a })).toBeNull();
    expect(w.store.mailboxes.get(projects, { accountId: w.a })).toBeNull();
    expect(() => w.store.conversations.list({})).toThrow(StorageValidationError);
  });

  it('applies list filters', () => {
    const w = world();
    expect(
      names(
        w,
        w.store.conversations.list({ view: 'all', starred: true }).items.map((i) => i.id),
      ),
    ).toEqual(['A11']);
    expect(
      names(
        w,
        w.store.conversations.list({ view: 'inbox', unread: false }).items.map((i) => i.id),
      ),
    ).toEqual(['A11']);
    expect(
      names(
        w,
        w.store.conversations.list({ view: 'all', priority: 'high' }).items.map((i) => i.id),
      ),
    ).toEqual(['A7']);
  });

  it('summaries map onto the contracts and counts match', () => {
    const w = world();
    const s = w.store.conversations.get(w.c.A11 as ConversationId);
    expect(s).toMatchObject({
      accountId: w.a,
      messageCount: 1,
      unreadCount: 0,
      starred: true,
      pinned: false,
      priority: 'normal',
      snoozedUntil: null,
      pending: false,
      failed: false,
    });
    expect(s?.roles).toEqual(['inbox', 'starred']);
    expect(s?.mailboxIds).toHaveLength(2);
    expect(w.store.conversations.get(w.c.A8 as ConversationId)?.snoozedUntil).toBe(
      new Date(w.now() + 3600_000).toISOString(),
    );
    const counts = w.store.conversations.counts();
    expect(counts.unified.inbox).toBe(3); // A1, A7, B1 (A8 snoozed, A11 read)
    expect(counts.unified.unread).toBe(3);
    expect(counts.unified.priority).toBe(1);
    expect(counts.unified.snoozed).toBe(1);
    expect(counts.unified.junk).toBe(1); // A4 (B4 is read)
    expect(counts.unified.trash).toBe(1);
    expect(counts.unified.done).toBe(1); // B2
    expect(counts.unified.scheduled).toBe(0);
    expect(counts.accounts).toEqual({ [w.a]: 2, [w.b]: 1 });
  });

  it('recomputes placement and aggregates when membership and flags change', () => {
    const w = world();
    const id = w.c.A1 as ConversationId;
    w.store.messages.applyMailboxDelta(w.a, 'A1', [], ['INBOX']);
    expect(view(w, 'inbox')).not.toContain('A1');
    expect(view(w, 'done')).toContain('A1');
    w.store.messages.applyMailboxDelta(w.a, 'A1', ['TRASH'], []);
    expect(view(w, 'trash')).toContain('A1');
    expect(view(w, 'all')).not.toContain('A1');
    w.store.messages.setFlags(w.a, 'A1', {
      seen: true,
      flagged: true,
      answered: false,
      draft: false,
    });
    expect(w.store.conversations.get(id)).toMatchObject({ unreadCount: 0, starred: true });
    // Mailbox counters follow membership and unread state.
    const inbox = w.store.mailboxes.get(w.store.mailboxes.idByKey(w.a, 'INBOX') as never);
    expect(inbox?.totalCount).toBe(4); // A3, A7, A8, A11
    expect(inbox?.unreadCount).toBe(3); // A3, A7, A8
  });

  it('a mailbox role change re-places its messages', () => {
    const w = world();
    w.store.mailboxes.upsert(w.b, {
      key: 'Projects',
      kind: 'folder',
      role: 'junk',
      name: 'Projects',
      path: ['Projects'],
      parentKey: null,
      selectable: true,
    });
    expect(view(w, 'junk', w.b)).toEqual(['B3', 'B4']);
  });
});
