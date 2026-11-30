import type { AccountId, ConversationId } from '@shm/contracts';
import { describe, expect, it } from 'vitest';
import { buildMatchExpression, quoteFtsTerm, type SearchFilter, type Store } from '../src';
import { foldersAccount, labelsAccount, msg, openRaw, openTestStore } from './helpers';

const F: SearchFilter = {
  text: [],
  from: [],
  to: [],
  subject: [],
  hasAttachment: null,
  unread: null,
  starred: null,
  placement: null,
  after: null,
  before: null,
};

const DAY = 86_400_000;
const T0 = Date.UTC(2026, 2, 1);

interface Fixture {
  store: Store;
  a: AccountId;
  b: AccountId;
  ids: Record<string, ConversationId>;
}

function fixture(): Fixture & { dataDir: string; key: Buffer } {
  const { store, dataDir, key } = openTestStore();
  const a = labelsAccount(store, 'alpha');
  const b = foldersAccount(store, 'beta');
  const ids: Record<string, ConversationId> = {};
  const add = (
    name: string,
    acct: AccountId,
    o: {
      subject: string;
      body: string;
      from: string;
      to: string;
      mailboxKeys?: string[];
      seen?: boolean;
      flagged?: boolean;
      att?: boolean;
      day: number;
    },
  ) => {
    const r = store.messages.upsert(
      acct,
      msg({
        key: name,
        mailboxKeys: o.mailboxKeys ?? ['INBOX'],
        flags: {
          seen: o.seen ?? false,
          flagged: o.flagged ?? false,
          answered: false,
          draft: false,
        },
        receivedAt: T0 + o.day * DAY,
        hasAttachments: o.att ?? false,
        h: {
          subject: o.subject,
          from: [{ name: o.from.split('@')[0] ?? null, address: o.from }],
          to: [{ name: null, address: o.to }],
        },
      }),
    );
    store.messages.putBody(r.messageId, { text: o.body, html: null, rawHeaders: null });
    ids[name] = r.conversationId;
  };
  add('invoice', a, {
    subject: 'Invoice March',
    body: 'Please find the quarterly invoice attached.',
    from: 'billing@example.com',
    to: 'owner@example.com',
    att: true,
    day: 1,
  });
  add('lunch', a, {
    subject: 'Lunch on Friday?',
    body: 'Café near the office, the usual place.',
    from: 'friend@example.org',
    to: 'owner@example.com',
    seen: true,
    flagged: true,
    day: 2,
  });
  add('trashinv', a, {
    subject: 'Old invoice',
    body: 'An invoice that was thrown away.',
    from: 'billing@example.com',
    to: 'owner@example.com',
    mailboxKeys: ['TRASH'],
    day: 3,
  });
  add('report', b, {
    subject: 'Quarterly report',
    body: 'Numbers for the quarter, invoice totals included.',
    from: 'finance@example.net',
    to: 'team@example.org',
    mailboxKeys: ['Archive'],
    seen: true,
    day: 4,
  });
  add('hostile', b, {
    subject: 'Weird "quoted" NEAR(subject) * : -- DROP TABLE messages;',
    body: 'contains a colon: and a star * and NEAR( things',
    from: 'odd@example.net',
    to: 'team@example.org',
    day: 5,
  });
  return { store, a, b, ids, dataDir, key };
}

function names(f: Fixture, filter: Partial<SearchFilter>, accountId?: AccountId): string[] {
  const rev = new Map(Object.entries(f.ids).map(([k, v]) => [v, k]));
  return f.store.search
    .search({ ...F, ...filter }, { accountId, limit: 50 })
    .items.map((i) => rev.get(i.id) ?? i.id)
    .sort();
}

describe('search', () => {
  it('free text matches subject, sender, recipients and body; trash/junk excluded by default', () => {
    const f = fixture();
    expect(names(f, { text: ['invoice'] })).toEqual(['invoice', 'report']);
    expect(names(f, { text: ['invoice'], placement: 'trash' })).toEqual(['trashinv']);
    expect(names(f, { text: ['quarterly', 'invoice'] })).toEqual(['invoice', 'report']);
    expect(names(f, { text: ['quarterly', 'attached'] })).toEqual(['invoice']);
    expect(names(f, { text: ['cafe'] })).toEqual(['lunch']); // diacritics folded
    expect(names(f, { text: ['"usual place"'.replace(/"/g, '')] })).toEqual(['lunch']); // phrase
    expect(names(f, { text: ['place usual'] })).toEqual([]); // phrase order matters
    expect(names(f, { text: ['friend'] })).toEqual(['lunch']); // sender
    expect(names(f, { text: ['team'] })).toEqual(['hostile', 'report']); // recipients
  });

  it('field filters: from, to, subject (each entry must match)', () => {
    const f = fixture();
    expect(names(f, { from: ['billing@example.com'] })).toEqual(['invoice']);
    expect(names(f, { from: ['billing'], placement: 'trash' })).toEqual(['trashinv']);
    expect(names(f, { to: ['team@example.org'] })).toEqual(['hostile', 'report']);
    expect(names(f, { subject: ['quarterly'] })).toEqual(['report']);
    expect(names(f, { subject: ['quarterly', 'report'] })).toEqual(['report']);
    expect(names(f, { subject: ['quarterly', 'march'] })).toEqual([]);
    // "invoice" appears in report's body but not its subject.
    expect(names(f, { subject: ['invoice'] })).toEqual(['invoice']);
    expect(names(f, { from: ['friend'], text: ['invoice'] })).toEqual([]);
  });

  it('flag, placement and date filters', () => {
    const f = fixture();
    expect(names(f, { hasAttachment: true })).toEqual(['invoice']);
    expect(names(f, { unread: true })).toEqual(['hostile', 'invoice']);
    expect(names(f, { unread: false })).toEqual(['lunch', 'report']);
    expect(names(f, { starred: true })).toEqual(['lunch']);
    expect(names(f, { placement: 'archive' })).toEqual(['report']);
    expect(names(f, { after: T0 + 2 * DAY, before: T0 + 5 * DAY })).toEqual(['lunch', 'report']);
    expect(names(f, { text: ['invoice'] }, f.b)).toEqual(['report']);
    expect(names(f, { text: ['invoice'] }, f.a)).toEqual(['invoice']);
  });

  it('hostile terms are quoted, never interpreted as FTS or SQL syntax', () => {
    const f = fixture();
    const hostile = [
      '"',
      '""',
      '*',
      ':',
      'NEAR(',
      'NEAR(a b)',
      'subject:',
      'body : x',
      'a OR b',
      'NOT invoice',
      '-invoice',
      '(',
      ')',
      '^',
      "'; DROP TABLE messages; --",
      '" OR 1=1 --',
      '{subject}: x',
      'x"*',
      '\u0000',
      'a'.repeat(5000),
    ];
    for (const t of hostile) {
      for (const field of ['text', 'from', 'to', 'subject'] as const) {
        expect(() => f.store.search.search({ ...F, [field]: [t] }, { limit: 10 })).not.toThrow();
      }
    }
    // Quoted, "NEAR(" is just the word "near": it matches the lunch body too, not an operator.
    expect(names(f, { text: ['NEAR('] })).toEqual(['hostile', 'lunch']);
    expect(names(f, { text: ['NEAR(subject)'] })).toEqual(['hostile']);
    expect(names(f, { text: ['"quoted"'] })).toEqual(['hostile']);
    expect(names(f, { text: ['a OR b'] })).toEqual([]); // phrase, not an OR query
    expect(names(f, { text: ['NOT invoice'] })).toEqual([]);
    expect(names(f, { text: ['DROP TABLE messages'] })).toEqual(['hostile']);
    expect(names(f, { text: ['*'] }).length).toBe(4); // punctuation-only free text is ignored
    expect(names(f, { from: ['*'] })).toEqual([]); // a field term that can never match
    // The database is intact.
    const raw = openRaw(f.dataDir, f.key);
    expect((raw.prepare('SELECT count(*) AS n FROM messages').get() as { n: number }).n).toBe(5);
    raw.close();
  });

  it('quotes terms exactly', () => {
    expect(quoteFtsTerm('he said "hi"')).toBe('"he said ""hi"""');
    expect(quoteFtsTerm('***')).toBeNull();
    expect(
      buildMatchExpression({ ...F, text: ['a'], from: ['b'], to: ['c'], subject: ['d'] }),
    ).toBe('"a" AND sender : "b" AND recipients : "c" AND subject : "d"');
    expect(buildMatchExpression(F)).toBeNull();
  });

  it('paginates with a keyset cursor', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    for (let i = 0; i < 45; i++) {
      const r = store.messages.upsert(a, msg({ receivedAt: T0 + i * 1000 }));
      store.messages.putBody(r.messageId, {
        text: `common term ${i}`,
        html: null,
        rawHeaders: null,
      });
    }
    const seen: string[] = [];
    let cursor: string | undefined;
    let pages = 0;
    do {
      const p = store.search.search({ ...F, text: ['common'] }, { limit: 20, cursor });
      seen.push(...p.items.map((i) => i.id));
      cursor = p.nextCursor ?? undefined;
      pages++;
    } while (cursor);
    expect(pages).toBe(3);
    expect(new Set(seen).size).toBe(45);
  });

  it('gives the same answer on the many-matches plan (above the 2000-match threshold)', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    const expected = new Set<string>();
    const expectedUnread = new Set<string>();
    store.transaction(() => {
      for (let i = 0; i < 2400; i++) {
        const inTrash = i % 10 === 0;
        const unread = i % 3 === 0;
        const r = store.messages.upsert(
          a,
          msg({
            threadKey: `bulk-${Math.floor(i / 3)}`,
            mailboxKeys: inTrash ? ['TRASH'] : ['INBOX'],
            flags: { seen: !unread, flagged: false, answered: false, draft: false },
            receivedAt: T0 + i * 1000,
          }),
        );
        store.messages.putBody(r.messageId, {
          text: `bulkword item ${i}`,
          html: null,
          rawHeaders: null,
        });
        if (!inTrash) {
          expected.add(r.conversationId);
          if (unread) expectedUnread.add(r.conversationId);
        }
      }
    });
    const collect = (filter: Partial<SearchFilter>) => {
      const ids: string[] = [];
      let cursor: string | undefined;
      do {
        const p = store.search.search({ ...F, ...filter }, { limit: 100, cursor });
        ids.push(...p.items.map((i) => i.id));
        cursor = p.nextCursor ?? undefined;
      } while (cursor);
      return ids;
    };
    const all = collect({ text: ['bulkword'] });
    expect(new Set(all).size).toBe(all.length);
    expect(new Set(all)).toEqual(expected);
    expect(new Set(collect({ text: ['bulkword'], unread: true }))).toEqual(expectedUnread);
    // A rare term in the same store takes the collecting plan and agrees too.
    expect(collect({ text: ['item 7'] })).toHaveLength(1);
  });

  it('stays in sync with body updates and deletions, reports coverage, and rebuilds', () => {
    const f = fixture();
    const id = f.store.messages.idByKey(f.a, 'lunch');
    if (!id) throw new Error('missing');
    f.store.messages.putBody(id, {
      text: 'Changed plans: dinner instead',
      html: null,
      rawHeaders: null,
    });
    expect(names(f, { text: ['cafe'] })).toEqual([]);
    expect(names(f, { text: ['dinner'] })).toEqual(['lunch']);
    f.store.messages.deleteBody(id);
    expect(names(f, { text: ['dinner'] })).toEqual([]);
    expect(names(f, { text: ['lunch'] })).toEqual(['lunch']); // still found by subject
    f.store.messages.remove(f.a, 'invoice');
    expect(names(f, { text: ['quarterly', 'attached'] })).toEqual([]);
    const cov = f.store.search.coverage();
    expect(cov).toMatchObject({ messageCount: 4, bodiesIndexed: 3, complete: false });
    expect(cov.oldestIndexedAt).toBe(new Date(T0 + 2 * DAY).toISOString());
    expect(f.store.search.rebuildIndex(2)).toBe(4);
    expect(names(f, { text: ['invoice'] })).toEqual(['report']);
    expect(names(f, { text: ['invoice'], placement: 'trash' })).toEqual(['trashinv']);
  });
});
