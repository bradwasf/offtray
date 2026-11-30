import { ProviderError, type SyncChange } from '@shm/contracts';
import { syntheticMessage } from '@shm/testing-protocols';
import { afterEach, describe, expect, it } from 'vitest';
import { mailboxKey, parseMessageKey } from '../src';
import { collect, createHarness, signal, type Harness, like } from './harness';

const harnesses: Harness[] = [];
async function harness(options: Parameters<typeof createHarness>[0] = {}): Promise<Harness> {
  const h = await createHarness(options);
  harnesses.push(h);
  return h;
}

afterEach(async () => {
  for (const h of harnesses.splice(0)) {
    // Every test must leave no flag-setting fetch and no global expunge behind.
    expect(h.imap.flagSettingFetches()).toEqual([]);
    expect(h.imap.globalExpunges()).toEqual([]);
    expect(h.imap.seenByFetch).toEqual([]);
    await h.close();
  }
});

const DAY = 86_400_000;
const BASE = Date.UTC(2026, 5, 1);

function seed(h: Harness, folder: string, count: number, startDay = 0): void {
  for (let i = 0; i < count; i++) {
    h.imap.addMessage(
      folder,
      syntheticMessage({ subject: `${folder} ${i}`, date: new Date(BASE + (startDay + i) * DAY) }),
      {
        internalDate: new Date(BASE + (startDay + i) * DAY),
      },
    );
  }
}

const upserts = (changes: SyncChange[]): Array<Extract<SyncChange, { type: 'message_upsert' }>> =>
  changes.filter(
    (c): c is Extract<SyncChange, { type: 'message_upsert' }> => c.type === 'message_upsert',
  );
const all = (batches: Array<{ changes: SyncChange[] }>): SyncChange[] =>
  batches.flatMap((b) => b.changes);

describe('initial sync', () => {
  it('reports every folder then every message, inbox first and newest first, in bounded batches', async () => {
    const h = await harness();
    seed(h, 'INBOX', 23);
    seed(h, 'Sent', 4);
    seed(h, 'Archive', 3);
    h.imap.addMessage(
      'INBOX',
      syntheticMessage({
        subject: 'With attachment',
        attachmentName: 'notes.txt',
        references: ['<a@example.test>', '<b@example.test>'],
        inReplyTo: '<b@example.test>',
        messageId: '<m1@example.test>',
      }),
      { flags: ['\\Seen', '\\Flagged'], internalDate: new Date(BASE + 40 * DAY) },
    );
    const adapter = h.createAdapter();
    const batches = await collect(adapter, { cursor: null, batchSize: 7 });
    expect(batches.every((b) => b.changes.length <= 7)).toBe(true);
    const changes = all(batches);
    const firstMessage = changes.findIndex((c) => c.type === 'message_upsert');
    const mailboxUpserts = changes.filter((c) => c.type === 'mailbox_upsert');
    expect(mailboxUpserts).toHaveLength(6);
    expect(changes.slice(0, firstMessage).every((c) => c.type === 'mailbox_upsert')).toBe(true);
    const messages = upserts(changes).map((c) => c.message);
    expect(messages).toHaveLength(31);
    expect(new Set(messages.map((m) => m.key)).size).toBe(31);
    const inboxKey = mailboxKey('INBOX');
    const inbox = messages.filter((m) => m.mailboxKeys[0] === inboxKey);
    expect(messages.slice(0, 24).every((m) => m.mailboxKeys[0] === inboxKey)).toBe(true);
    const receivedOrder = inbox.map((m) => m.receivedAt);
    expect(receivedOrder).toEqual([...receivedOrder].sort((a, b) => b - a));
    const rich = inbox.find((m) => m.headers.subject === 'With attachment');
    expect(rich).toMatchObject({
      threadKey: null,
      flags: { seen: true, flagged: true, answered: false, draft: false },
      hasAttachments: true,
      headers: {
        messageId: '<m1@example.test>',
        inReplyTo: '<b@example.test>',
        references: ['<a@example.test>', '<b@example.test>'],
        from: [{ name: 'Sender Example', address: 'sender@example.test' }],
      },
    });
    expect(inbox.find((m) => m.headers.subject === 'INBOX 0')?.hasAttachments).toBe(false);
    // Identity is folder + UIDVALIDITY + UID, never Message-ID.
    const loc = parseMessageKey(rich?.key ?? '');
    expect(loc).toMatchObject({ path: 'INBOX', uid: 24 });
    // Metadata only: no full-body fetch during sync.
    expect(h.imap.commands('UID FETCH').some((c) => /BODY\.PEEK\[\]/.test(c.args))).toBe(false);
    expect(h.imap.commands('UID FETCH').some((c) => /HEADER\.FIELDS/.test(c.args))).toBe(true);
    expect(h.imap.commands('SELECT')).toHaveLength(0); // sync only EXAMINEs
  });

  it('honours the since window', async () => {
    const h = await harness();
    seed(h, 'INBOX', 10);
    const adapter = h.createAdapter();
    const batches = await collect(adapter, { cursor: null, since: BASE + 6 * DAY });
    expect(
      upserts(all(batches))
        .map((c) => c.message.headers.subject)
        .sort(),
    ).toEqual(['INBOX 6', 'INBOX 7', 'INBOX 8', 'INBOX 9']);
  });

  it('resumes from every intermediate cursor without skipping or repeating', async () => {
    const h = await harness();
    seed(h, 'INBOX', 12);
    seed(h, 'Archive', 5);
    const adapter = h.createAdapter();
    const full = await collect(adapter, { cursor: null, batchSize: 4 });
    const expected = new Set(upserts(all(full)).map((c) => c.message.key));
    expect(expected.size).toBe(17);
    for (let i = 0; i < full.length - 1; i++) {
      const committed = upserts(all(full.slice(0, i + 1))).map((c) => c.message.key);
      const resumed = upserts(
        all(await collect(adapter, { cursor: full[i]?.cursor ?? null, batchSize: 4 })),
      ).map((c) => c.message.key);
      const combined = [...committed, ...resumed];
      expect(new Set(combined)).toEqual(expected);
      expect(combined).toHaveLength(expected.size);
    }
  });

  it('picks up mail that arrives during the initial sync exactly once', async () => {
    const h = await harness();
    seed(h, 'INBOX', 10);
    const adapter = h.createAdapter();
    const keys: string[] = [];
    let cursor: string | null = null;
    let delivered = false;
    for await (const batch of adapter.sync({ cursor: null, since: null, batchSize: 3 }, signal())) {
      keys.push(...upserts(batch.changes).map((c) => c.message.key));
      cursor = batch.cursor;
      if (!delivered) {
        delivered = true;
        h.imap.addMessage('INBOX', syntheticMessage({ subject: 'late arrival' }));
      }
    }
    const next = await collect(adapter, { cursor });
    keys.push(...upserts(all(next)).map((c) => c.message.key));
    expect(keys).toHaveLength(11);
    expect(new Set(keys).size).toBe(11);
  });
});

describe('incremental sync', () => {
  it('reports new messages, CONDSTORE flag changes and removals', async () => {
    const h = await harness();
    seed(h, 'INBOX', 5);
    const adapter = h.createAdapter();
    const initial = await collect(adapter, { cursor: null });
    let cursor = initial[initial.length - 1]?.cursor ?? null;

    h.imap.addMessage('INBOX', syntheticMessage({ subject: 'new one' }));
    h.imap.setFlags('INBOX', 2, ['\\Seen']);
    h.imap.removeMessage('INBOX', 3);
    const batches = await collect(adapter, { cursor });
    const changes = all(batches);
    expect(upserts(changes).map((c) => c.message.headers.subject)).toEqual(['new one']);
    const flags = changes.filter((c) => c.type === 'message_flags');
    expect(flags).toEqual([
      {
        type: 'message_flags',
        key: like(/:2$/),
        flags: { seen: true, flagged: false, answered: false, draft: false },
      },
    ]);
    expect(changes.filter((c) => c.type === 'message_remove')).toEqual([
      { type: 'message_remove', key: like(/:3$/) },
    ]);
    expect(h.imap.commands('UID FETCH').some((c) => /CHANGEDSINCE/.test(c.args))).toBe(true);

    cursor = batches[batches.length - 1]?.cursor ?? null;
    const quiet = await collect(adapter, { cursor });
    expect(all(quiet).filter((c) => c.type !== 'mailbox_upsert')).toEqual([]);
  });

  it('re-polls flags with a bounded window when CONDSTORE is missing', async () => {
    const h = await harness({
      capabilities: ['IMAP4rev1', 'AUTH=PLAIN', 'MOVE', 'UIDPLUS', 'IDLE', 'SPECIAL-USE'],
    });
    seed(h, 'INBOX', 8);
    const adapter = h.createAdapter({}, { flagPollLimit: 4 });
    const initial = await collect(adapter, { cursor: null });
    const cursor = initial[initial.length - 1]?.cursor ?? null;
    h.imap.setFlags('INBOX', 8, ['\\Flagged']);
    const changes = all(await collect(adapter, { cursor }));
    const flags = changes.filter((c) => c.type === 'message_flags');
    expect(flags.length).toBeLessThanOrEqual(4);
    expect(flags).toContainEqual({
      type: 'message_flags',
      key: like(/:8$/),
      flags: { seen: false, flagged: true, answered: false, draft: false },
    });
  });

  it('emits mailbox_reset and re-syncs the folder when UIDVALIDITY changes', async () => {
    const h = await harness();
    seed(h, 'INBOX', 3);
    const adapter = h.createAdapter();
    const initial = await collect(adapter, { cursor: null });
    const oldKeys = upserts(all(initial)).map((c) => c.message.key);
    h.imap.bumpUidValidity('INBOX');
    const changes = all(
      await collect(adapter, { cursor: initial[initial.length - 1]?.cursor ?? null }),
    );
    const resetIndex = changes.findIndex(
      (c) => c.type === 'mailbox_reset' && c.mailboxKey === mailboxKey('INBOX'),
    );
    expect(resetIndex).toBeGreaterThanOrEqual(0);
    const after = upserts(changes.slice(resetIndex + 1)).map((c) => c.message.key);
    expect(after).toHaveLength(3);
    expect(after.some((k) => oldKeys.includes(k))).toBe(false);
  });

  it('reports folder rename and delete', async () => {
    const h = await harness();
    h.imap.createFolder('Projects');
    seed(h, 'Projects', 2);
    h.imap.createFolder('Old');
    const adapter = h.createAdapter();
    const initial = await collect(adapter, { cursor: null });
    h.imap.renameFolder('Projects', 'Projects 2026');
    h.imap.deleteFolder('Old');
    const changes = all(
      await collect(adapter, { cursor: initial[initial.length - 1]?.cursor ?? null }),
    );
    expect(changes).toContainEqual({ type: 'mailbox_remove', mailboxKey: mailboxKey('Projects') });
    expect(changes).toContainEqual({ type: 'mailbox_remove', mailboxKey: mailboxKey('Old') });
    expect(
      changes.some(
        (c) => c.type === 'mailbox_upsert' && c.mailbox.key === mailboxKey('Projects 2026'),
      ),
    ).toBe(true);
    expect(
      upserts(changes).filter((c) => c.message.mailboxKeys[0] === mailboxKey('Projects 2026')),
    ).toHaveLength(2);
  });

  it('rejects an unreadable cursor as invalid_cursor', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    await expect(collect(adapter, { cursor: '{"version":7}' })).rejects.toMatchObject({
      category: 'invalid_cursor',
    });
    await expect(collect(adapter, { cursor: 'not json' })).rejects.toMatchObject({
      category: 'invalid_cursor',
    });
  });
});

describe('failures during sync', () => {
  it('a single dropped connection during a read is retried once transparently', async () => {
    const h = await harness();
    seed(h, 'INBOX', 6);
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    h.imap.injectFault({
      command: 'UID FETCH',
      match: (args) => /ENVELOPE/.test(args),
      action: { type: 'drop' },
    });
    const keys = upserts(all(await collect(adapter, { cursor: null }))).map((c) => c.message.key);
    expect(new Set(keys).size).toBe(6);
    expect(h.imap.connectionCount).toBe(2);
  });

  it('a dropped connection mid-fetch is transient and the sync resumes from the last cursor', async () => {
    const h = await harness();
    seed(h, 'INBOX', 20);
    const adapter = h.createAdapter();
    const committed: string[] = [];
    let cursor: string | null = null;
    let thrown: unknown = null;
    try {
      let n = 0;
      for await (const batch of adapter.sync(
        { cursor: null, since: null, batchSize: 5 },
        signal(),
      )) {
        committed.push(...upserts(batch.changes).map((c) => c.message.key));
        cursor = batch.cursor;
        n += 1;
        if (n === 1) {
          // Twice: a single drop is absorbed by the one reconnect-and-retry for reads.
          h.imap.injectFault({
            command: 'UID FETCH',
            match: (args) => /ENVELOPE/.test(args),
            times: 2,
            action: { type: 'drop', afterUntagged: 2 },
          });
        }
      }
    } catch (err) {
      thrown = err;
    }
    expect(thrown).toBeInstanceOf(ProviderError);
    expect((thrown as ProviderError).category).toBe('transient');
    const resumed = upserts(all(await collect(adapter, { cursor }))).map((c) => c.message.key);
    const keys = [...committed, ...resumed];
    expect(keys).toHaveLength(20);
    expect(new Set(keys).size).toBe(20);
  });

  it('honours abort between batches', async () => {
    const h = await harness();
    seed(h, 'INBOX', 20);
    const adapter = h.createAdapter();
    const controller = new AbortController();
    const iterate = async (): Promise<number> => {
      let n = 0;
      for await (const _batch of adapter.sync(
        { cursor: null, since: null, batchSize: 3 },
        controller.signal,
      )) {
        n += 1;
        if (n === 2) {
          controller.abort();
        }
      }
      return n;
    };
    await expect(iterate()).rejects.toMatchObject({ name: 'AbortError' });
  });

  it('honours abort during a slow server response', async () => {
    const h = await harness();
    seed(h, 'INBOX', 3);
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    h.imap.injectFault({ command: 'UID SEARCH', action: { type: 'delay', ms: 2_000 } });
    const controller = new AbortController();
    setTimeout(() => controller.abort(), 50);
    const started = Date.now();
    const run = async (): Promise<void> => {
      for await (const _batch of adapter.sync(
        { cursor: null, since: null, batchSize: 3 },
        controller.signal,
      )) {
        // drain
      }
    };
    await expect(run()).rejects.toMatchObject({ name: 'AbortError' });
    expect(Date.now() - started).toBeLessThan(1_000);
    // The adapter reconnects for the next operation.
    const batches = await collect(adapter, { cursor: null });
    expect(upserts(all(batches))).toHaveLength(3);
  });
});

describe('fetchRaw', () => {
  it('returns the source with BODY.PEEK[] and leaves \\Seen untouched', async () => {
    const h = await harness();
    h.imap.addMessage('INBOX', syntheticMessage({ subject: 'Raw me', body: 'Body text.' }));
    const adapter = h.createAdapter();
    const [message] = upserts(all(await collect(adapter, { cursor: null }))).map((c) => c.message);
    const raw = Buffer.from(await adapter.fetchRaw(message?.key ?? '', signal())).toString('utf8');
    expect(raw).toContain('Subject: Raw me');
    expect(raw).toContain('Body text.');
    expect(h.imap.messages('INBOX')[0]?.flags.has('\\Seen')).toBe(false);
    expect(h.imap.commands('UID FETCH').some((c) => /BODY\.PEEK\[\]/.test(c.args))).toBe(true);
  });

  it('is not_found when the UID is gone or UIDVALIDITY changed', async () => {
    const h = await harness();
    h.imap.addMessage('INBOX', syntheticMessage());
    h.imap.addMessage('INBOX', syntheticMessage());
    const adapter = h.createAdapter();
    const keys = upserts(all(await collect(adapter, { cursor: null }))).map((c) => c.message.key);
    h.imap.removeMessage('INBOX', 2);
    await expect(
      adapter.fetchRaw(keys.find((k) => k.endsWith(':2')) ?? '', signal()),
    ).rejects.toMatchObject({ category: 'not_found' });
    h.imap.bumpUidValidity('INBOX');
    await expect(
      adapter.fetchRaw(keys.find((k) => k.endsWith(':1')) ?? '', signal()),
    ).rejects.toMatchObject({ category: 'not_found' });
    await expect(adapter.fetchRaw('garbage', signal())).rejects.toMatchObject({
      category: 'not_found',
    });
  });
});
