/**
 * Storage benchmark (not a test). Loads synthetic messages into a fresh
 * encrypted store in a temp directory and reports latency percentiles for the
 * hot read paths. All data is generated here; nothing leaves the machine.
 *
 *   corepack pnpm --filter @shm/storage bench            # 100 000 messages
 *   BENCH_MESSAGES=20000 corepack pnpm --filter @shm/storage bench
 */
import { randomBytes } from 'node:crypto';
import { mkdtempSync, rmSync, statSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type { AccountId, MailboxRole } from '@shm/contracts';
import { type MessageInput, type SearchFilter, Store } from '../src';

const TOTAL = Number(process.env.BENCH_MESSAGES ?? 100_000);
const ITERATIONS = 200;

/** Deterministic PRNG (mulberry32) so runs are comparable. */
function prng(seed: number): () => number {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}
const rnd = prng(42);
const pick = <T>(xs: readonly T[]): T => xs[Math.floor(rnd() * xs.length)] as T;

const WORDS = (
  'meeting project report invoice schedule update review budget design release ' +
  'travel lunch weekend contract proposal deadline summary feedback agenda notes ' +
  'quarter figures launch planning hiring offer team status question answer ' +
  'document draft final version approve request support ticket order shipping ' +
  'delivery receipt payment account access security reminder event calendar'
).split(' ');
const PEOPLE = Array.from({ length: 400 }, (_, i) => `person${i}`);

/** 3 000 pseudo-words for a long tail: each appears in roughly 0.2% of bodies. */
const RARE = Array.from({ length: 3000 }, (_, i) => `term${i}x`);

function sentence(n: number): string {
  return Array.from({ length: n }, () => pick(WORDS)).join(' ');
}

function percentile(samples: number[], p: number): number {
  const s = [...samples].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.floor((p / 100) * s.length))] ?? NaN;
}

function measure(
  fn: () => unknown,
  iterations = ITERATIONS,
): { p50: number; p95: number; max: number } {
  for (let i = 0; i < 5; i++) fn(); // warm up statement caches
  const samples: number[] = [];
  for (let i = 0; i < iterations; i++) {
    const t = process.hrtime.bigint();
    fn();
    samples.push(Number(process.hrtime.bigint() - t) / 1e6);
  }
  const r = (v: number) => Math.round(v * 100) / 100;
  return {
    p50: r(percentile(samples, 50)),
    p95: r(percentile(samples, 95)),
    max: r(Math.max(...samples)),
  };
}

const dir = mkdtempSync(join(tmpdir(), 'shm-bench-'));
try {
  const store = Store.open({ dataDir: join(dir, 'data'), key: randomBytes(32) });
  const accounts: AccountId[] = [];
  for (const name of ['bench-a', 'bench-b']) {
    const acct = store.accounts.create({
      provider: 'mock',
      presetId: null,
      displayName: name,
      emailAddress: `${name}@example.com`,
      capabilities: {
        mailboxModel: 'labels',
        nativeThreads: true,
        archive: true,
        trash: true,
        spam: true,
        move: true,
        copy: false,
        star: true,
        serverDrafts: true,
        serverSearch: false,
        push: false,
        automaticSentCopy: true,
        createMailbox: true,
        sendAs: true,
        incrementalSync: 'history',
      },
    });
    for (const role of ['inbox', 'sent', 'drafts', 'trash', 'junk'] as MailboxRole[]) {
      store.mailboxes.upsert(acct.id, {
        key: role.toUpperCase(),
        kind: 'label',
        role,
        name: role,
        path: [role],
        parentKey: null,
        selectable: true,
      });
    }
    accounts.push(acct.id);
  }

  const start = Date.UTC(2020, 0, 1);
  const span = Date.UTC(2026, 0, 1) - start;
  const loadStart = process.hrtime.bigint();
  let thread = 0;
  let threadLeft = 0;
  let threadAccount = accounts[0] as AccountId;
  let threadSubject = '';
  const BATCH = 2000;
  for (let done = 0; done < TOTAL;) {
    store.transaction(() => {
      for (let i = 0; i < BATCH && done < TOTAL; i++, done++) {
        if (threadLeft === 0) {
          thread++;
          threadLeft = 1 + Math.floor(rnd() * 5);
          threadAccount = pick(accounts);
          threadSubject = `${sentence(3 + Math.floor(rnd() * 4))} ${thread}`;
        }
        threadLeft--;
        const r = rnd();
        const mailboxKeys =
          r < 0.12
            ? ['INBOX']
            : r < 0.2
              ? ['SENT']
              : r < 0.22
                ? ['TRASH']
                : r < 0.24
                  ? ['JUNK']
                  : [];
        const from = pick(PEOPLE);
        const m: MessageInput = {
          key: `m${done}`,
          threadKey: `t${thread}`,
          mailboxKeys,
          flags: { seen: rnd() > 0.15, flagged: rnd() < 0.03, answered: false, draft: false },
          receivedAt: start + Math.floor((done / TOTAL) * span) + Math.floor(rnd() * 60_000),
          sizeBytes: 2000 + Math.floor(rnd() * 50_000),
          headers: {
            messageId: `<m${done}@bench.example.com>`,
            inReplyTo: null,
            references: [],
            subject: threadSubject,
            date: null,
            from: [{ name: `Person ${from}`, address: `${from}@example.com` }],
            to: [{ name: null, address: `${pick(PEOPLE)}@example.org` }],
            cc: [],
            bcc: [],
            replyTo: [],
          },
          snippet: sentence(12),
          hasAttachments: rnd() < 0.1,
        };
        const res = store.messages.upsert(threadAccount, m);
        store.messages.putBody(res.messageId, {
          // Frequent words, five long-tail words, and one token unique to this message.
          text: `${sentence(60 + Math.floor(rnd() * 140))} ${Array.from({ length: 5 }, () => pick(RARE)).join(' ')} ref${done}x`,
          html: null,
          rawHeaders: null,
        });
      }
    });
  }
  const loadMs = Number(process.hrtime.bigint() - loadStart) / 1e6;
  store.checkpoint('TRUNCATE');

  // Cursor for a "deep" page: walk 10 pages into the unified inbox once.
  let deepCursor: string | undefined;
  for (let i = 0; i < 10; i++) {
    deepCursor =
      store.conversations.list({ view: 'inbox', limit: 50, cursor: deepCursor }).nextCursor ??
      undefined;
  }
  const empty: SearchFilter = {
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
  const results = {
    messages: TOTAL,
    conversations: thread,
    loadSeconds: Math.round(loadMs / 100) / 10,
    loadMessagesPerSecond: Math.round(TOTAL / (loadMs / 1000)),
    resultSizes: {
      inboxFirstPage: store.conversations.list({ view: 'inbox', limit: 50 }).items.length,
      inboxPage11: store.conversations.list({ view: 'inbox', limit: 50, cursor: deepCursor }).items
        .length,
      searchCommonWord: store.search.search({ ...empty, text: ['invoice'] }, { limit: 30 }).items
        .length,
      searchLongTailWord: store.search.search({ ...empty, text: ['term123x'] }, { limit: 30 }).items
        .length,
      searchUniqueOldToken: store.search.search({ ...empty, text: ['ref500x'] }, { limit: 30 })
        .items.length,
      searchFrom: store.search.search({ ...empty, from: ['person17@example.com'] }, { limit: 30 })
        .items.length,
      counts: store.conversations.counts().unified,
    },
    fileBytes: {
      main: statSync(join(dir, 'data', 'mail.db')).size,
      blobs: statSync(join(dir, 'data', 'blobs.db')).size,
    },
    ms: {
      inboxFirstPage50: measure(() => store.conversations.list({ view: 'inbox', limit: 50 })),
      inboxPage11_50: measure(() =>
        store.conversations.list({ view: 'inbox', limit: 50, cursor: deepCursor }),
      ),
      inboxOneAccountFirstPage50: measure(() =>
        store.conversations.list({ view: 'inbox', accountId: accounts[0], limit: 50 }),
      ),
      doneFirstPage50: measure(() => store.conversations.list({ view: 'done', limit: 50 })),
      viewCounts: measure(() => store.conversations.counts(), 50),
      searchCommonWord30: measure(() =>
        store.search.search({ ...empty, text: ['invoice'] }, { limit: 30 }),
      ),
      searchLongTailWord30: measure(() =>
        store.search.search({ ...empty, text: ['term123x'] }, { limit: 30 }),
      ),
      searchUniqueOldToken30: measure(() =>
        store.search.search({ ...empty, text: ['ref500x'] }, { limit: 30 }),
      ),
      searchTwoWords30: measure(() =>
        store.search.search({ ...empty, text: ['budget', 'review'] }, { limit: 30 }),
      ),
      searchFromFilter30: measure(() =>
        store.search.search({ ...empty, from: ['person17@example.com'] }, { limit: 30 }),
      ),
      searchUnreadOnly30: measure(
        () => store.search.search({ ...empty, unread: true }, { limit: 30 }),
        50,
      ),
    },
  };
  store.close();
  console.log(JSON.stringify(results, null, 2));
} finally {
  rmSync(dir, { recursive: true, force: true });
}
