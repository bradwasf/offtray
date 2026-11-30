import { ProviderError, type SyncBatch, type SyncChange } from '@shm/contracts';
import { composeMessage, createDataset, type SyntheticDataset } from '@shm/testing';
import { Mirror, runSync } from '@shm/testing/conformance';
import { beforeAll, describe, expect, it } from 'vitest';
import { createMockProvider, type MockProvider, type MockMailServer, VirtualClock } from '../src';

const NOW = Date.UTC(2026, 10, 30, 14, 0, 0);
const signal = new AbortController().signal;

async function drain(it: AsyncIterable<SyncBatch>): Promise<SyncBatch[]> {
  const out: SyncBatch[] = [];
  for await (const b of it) out.push(b);
  return out;
}

async function categoryOf(p: Promise<unknown>): Promise<string | null> {
  try {
    await p;
    return null;
  } catch (e) {
    return e instanceof ProviderError ? e.category : `non-provider-error:${String(e)}`;
  }
}

let demoPersonal: SyntheticDataset;
let demoWork: SyntheticDataset;

beforeAll(async () => {
  demoPersonal = await createDataset({
    dataset: 'demo',
    persona: 'personal',
    now: NOW,
    largeAttachmentBytes: 64 * 1024,
  });
  demoWork = await createDataset({
    dataset: 'demo',
    persona: 'work',
    now: NOW,
    largeAttachmentBytes: 64 * 1024,
  });
});

async function bundle(
  model: 'labels' | 'folders',
  persona: 'personal' | 'work' = 'personal',
  extra = {},
) {
  const b = await createMockProvider({
    now: NOW,
    model,
    persona,
    prebuiltDataset: persona === 'personal' ? demoPersonal : demoWork,
    ...extra,
  });
  await b.provider.connect(signal);
  return b;
}

const fresh = (label: string, subject = `Fresh ${label}`) =>
  composeMessage({
    messageId: `<${label}@mock-test.example>`,
    date: NOW,
    from: { name: 'Tester', address: 'tester@mock-test.example' },
    to: [{ name: 'Nora Castellan', address: 'nora.castellan@example.com' }],
    subject,
    text: `Body of ${label}\n`,
  });

describe('demo datasets through the mock provider', () => {
  for (const model of ['labels', 'folders'] as const) {
    for (const persona of ['personal', 'work'] as const) {
      it(`${model}/${persona}: initial sync mirrors every seeded message with exact bytes`, async () => {
        const { provider, dataset } = await bundle(model, persona);
        const mirror = new Mirror();
        await runSync(provider, mirror, { cursor: null, batchSize: 25 });
        expect(mirror.messages.size).toBe(dataset.size);
        const mailboxes = await provider.listMailboxes(signal);
        expect(mailboxes.some((m) => m.role === 'archive')).toBe(model === 'folders');
        for (const m of mailboxes) expect(m.kind).toBe(model === 'labels' ? 'label' : 'folder');
        for (const msg of [...mirror.messages.values()].slice(0, 40)) {
          const raw = await provider.fetchRaw(msg.key, signal);
          expect(raw.length).toBe(msg.sizeBytes);
          expect(msg.threadKey === null).toBe(model === 'folders');
          expect(msg.snippet === null).toBe(model === 'folders');
          expect(msg.mailboxKeys.length).toBe(model === 'folders' ? 1 : msg.mailboxKeys.length);
        }
        const unreadInbox = [...mirror.messages.values()].filter(
          (m) => mirror.inRole(m.headers.messageId ?? '', 'inbox') && !m.flags.seen,
        ).length;
        expect(unreadInbox).toBeGreaterThanOrEqual(8);
        expect(unreadInbox).toBeLessThanOrEqual(12);
      });
    }
  }
});

describe('durability: snapshot and restore', () => {
  for (const model of ['labels', 'folders'] as const) {
    it(`${model}: restored state is identical and previously issued cursors stay valid`, async () => {
      const a = await bundle(model);
      const mirrorA = new Mirror();
      await runSync(a.provider, mirrorA, { cursor: null });
      const cursorBefore = mirrorA.cursor as string;
      expect(a.server.snapshot().length).toBeLessThan(5000);

      const inbox = [...mirrorA.messages.values()].filter((m) =>
        mirrorA.inRole(m.headers.messageId ?? '', 'inbox'),
      );
      await a.provider.mutate({ type: 'archive', keys: [inbox[0]?.key ?? ''] }, signal);
      await a.provider.mutate(
        { type: 'set_flags', keys: [inbox[1]?.key ?? ''], add: ['flagged', 'seen'], remove: [] },
        signal,
      );
      await a.server.deliver(await fresh('snap-delivered'));
      const draft = await a.provider.saveDraft(
        { raw: await fresh('snap-draft'), replaceKey: null },
        signal,
      );
      const identity = (await a.provider.listIdentities(signal))[0];
      const send = await a.provider.send(
        {
          raw: await fresh('snap-sent'),
          envelope: { from: identity?.address ?? '', to: ['friend@mock-test.example'] },
          identityKey: identity?.key ?? '',
          draftKey: null,
          messageId: '<snap-sent@mock-test.example>',
        },
        signal,
      );
      expect(send.status).toBe('accepted');
      const userMailbox = (await a.provider.listMailboxes(signal)).find((m) => m.role === null);
      a.server.renameMailbox(userMailbox?.key ?? '', 'Renamed');
      if (model === 'folders') a.server.resetMailbox(a.server.roleKey('inbox') ?? '');

      const snapshot = a.server.snapshot();
      const b = await bundle(model, 'personal', { snapshot });
      expect(b.server.allMessages()).toEqual(a.server.allMessages());
      expect(b.server.listMailboxes()).toEqual(a.server.listMailboxes());
      expect(b.server.sentLog.map((s) => s.messageId)).toEqual(
        a.server.sentLog.map((s) => s.messageId),
      );
      const delivered = b.server.findKeysByMessageId('<snap-delivered@mock-test.example>');
      expect(delivered).toHaveLength(1);
      expect(
        Buffer.from(await b.provider.fetchRaw(delivered[0] ?? '', signal)).toString(),
      ).toContain('snap-delivered');
      expect(b.server.rowByKey(draft.key)).not.toBeNull();

      // The cursor issued before the snapshot resumes identically on both servers.
      const fromA = await drain(
        a.provider.sync({ cursor: cursorBefore, since: null, batchSize: 50 }, signal),
      );
      const fromB = await drain(
        b.provider.sync({ cursor: cursorBefore, since: null, batchSize: 50 }, signal),
      );
      expect(fromB).toEqual(fromA);
      expect(fromA.flatMap((x) => x.changes).length).toBeGreaterThan(3);
      // And the snapshot of the restored server round-trips.
      expect(JSON.parse(b.server.snapshot())).toEqual(JSON.parse(snapshot));
    });
  }

  it('rejects snapshots from another configuration or with invalid content', async () => {
    const a = await bundle('labels');
    const b = await bundle('folders');
    expect(() => b.server.restore(a.server.snapshot())).toThrow(/different configuration/);
    expect(() => a.server.restore('{not json')).toThrow(/not valid JSON/);
    expect(() => a.server.restore(JSON.stringify({ v: 1, rows: 'nope' }))).toThrow(/validation/);
  });

  it('notifies onChange listeners for every state change', async () => {
    let calls = 0;
    const { server, provider } = await createMockProvider({
      now: NOW,
      prebuiltDataset: demoPersonal,
      onChange: () => {
        calls++;
      },
    });
    await provider.connect(signal);
    await server.deliver(await fresh('onchange'));
    const key = server.findKeysByMessageId('<onchange@mock-test.example>')[0] ?? '';
    await provider.mutate({ type: 'set_flags', keys: [key], add: ['seen'], remove: [] }, signal);
    await provider.mutate({ type: 'set_flags', keys: [key], add: ['seen'], remove: [] }, signal); // noop
    expect(calls).toBe(2);
  });
});

describe('failure injection', () => {
  it('fails an operation with the chosen category and Retry-After, after N calls, a set number of times', async () => {
    const { server, provider } = await bundle('labels');
    server.failures.inject({
      operation: 'listMailboxes',
      category: 'rate_limited',
      retryAfterMs: 1500,
      afterCalls: 1,
      times: 2,
    });
    await expect(provider.listMailboxes(signal)).resolves.toBeDefined();
    const err = await provider.listMailboxes(signal).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ProviderError);
    expect((err as ProviderError).category).toBe('rate_limited');
    expect((err as ProviderError).retryAfterMs).toBe(1500);
    expect(await categoryOf(provider.listMailboxes(signal))).toBe('rate_limited');
    await expect(provider.listMailboxes(signal)).resolves.toBeDefined();
  });

  it('can fail in the middle of a sync stream; resuming from the last cursor loses nothing', async () => {
    const { server, provider, dataset } = await bundle('folders');
    server.failures.inject({ operation: 'sync', category: 'transient', afterBatches: 2 });
    const mirror = new Mirror();
    expect(await categoryOf(runSync(provider, mirror, { cursor: null, batchSize: 10 }))).toBe(
      'transient',
    );
    expect(mirror.messages.size).toBeGreaterThan(0);
    expect(mirror.messages.size).toBeLessThan(dataset.size);
    await runSync(provider, mirror, { batchSize: 10 });
    expect(mirror.messages.size).toBe(dataset.size);
  });

  it('applies latency on the server clock and honours abort while waiting', async () => {
    const clock = new VirtualClock(NOW);
    const { server, provider } = await bundle('labels', 'personal', { clock });
    server.failures.setLatency('listIdentities', 5000);
    let done = false;
    const p = provider.listIdentities(signal).then(() => {
      done = true;
    });
    await clock.advanceAsync(4999);
    expect(done).toBe(false);
    await clock.advanceAsync(1);
    await p;
    expect(done).toBe(true);
    const ac = new AbortController();
    const slow = provider.listIdentities(ac.signal);
    ac.abort();
    await expect(slow).rejects.toBeDefined();
  });

  it('partially fails a bulk mutation and leaves failed items untouched', async () => {
    const { server, provider } = await bundle('labels');
    const mirror = new Mirror();
    await runSync(provider, mirror, { cursor: null });
    const unread = [...mirror.messages.values()]
      .filter((m) => !m.flags.seen)
      .slice(0, 4)
      .map((m) => m.key);
    server.failures.failMutationItems({ every: 2, category: 'transient' });
    const out = await provider.mutate(
      { type: 'set_flags', keys: unread, add: ['seen'], remove: [] },
      signal,
    );
    expect(out.items.map((i) => i.status)).toEqual(['applied', 'failed', 'applied', 'failed']);
    expect(out.items[1]?.error?.category).toBe('transient');
    expect(server.rowByKey(unread[1] ?? '')?.flags.seen).toBe(false);
    expect(server.rowByKey(unread[0] ?? '')?.flags.seen).toBe(true);
  });

  it('reports an ambiguous send as unknown although the provider accepted it', async () => {
    for (const model of ['labels', 'folders'] as const) {
      const { server, provider } = await bundle(model);
      server.failures.ambiguousNextSend();
      const id = (await provider.listIdentities(signal))[0];
      const out = await provider.send(
        {
          raw: await fresh(`ambiguous-${model}`),
          envelope: { from: id?.address ?? '', to: ['friend@mock-test.example'] },
          identityKey: id?.key ?? '',
          draftKey: null,
          messageId: `<ambiguous-${model}@mock-test.example>`,
        },
        signal,
      );
      expect(out.status).toBe('unknown');
      expect(out.error?.category).toBe('ambiguous');
      expect(server.sentLog.at(-1)?.outcome).toBe('ambiguous');
      // A labels provider saved its Sent copy anyway; the folders adapter never got to append one.
      expect(server.findKeysByMessageId(`<ambiguous-${model}@mock-test.example>`)).toHaveLength(
        model === 'labels' ? 1 : 0,
      );
    }
  });

  it('revoked credentials surface as auth errors everywhere until restored', async () => {
    const { server, provider } = await bundle('labels');
    const waiting = provider.waitForChanges(signal).catch((e: unknown) => e);
    await runSync(provider, new Mirror(), { cursor: null });
    server.revokeCredentials();
    expect(await categoryOf(provider.connect(signal))).toBe('auth');
    expect(await categoryOf(provider.listMailboxes(signal))).toBe('auth');
    expect(
      await categoryOf(drain(provider.sync({ cursor: null, since: null, batchSize: 5 }, signal))),
    ).toBe('auth');
    await waiting;
    server.restoreCredentials();
    await provider.connect(signal);
    await expect(provider.listMailboxes(signal)).resolves.toBeDefined();
  });

  it('expired history and a truncated change log both raise invalid_cursor', async () => {
    const { server, provider } = await bundle('labels', 'personal', { maxLogEntries: 3 });
    const mirror = new Mirror();
    await runSync(provider, mirror, { cursor: null });
    const cursor = mirror.cursor;
    for (let i = 0; i < 5; i++) await server.deliver(await fresh(`trunc-${i}`));
    expect(
      await categoryOf(drain(provider.sync({ cursor, since: null, batchSize: 5 }, signal))),
    ).toBe('invalid_cursor');
    const m2 = new Mirror();
    await runSync(provider, m2, { cursor: null });
    server.expireCursors();
    expect(await categoryOf(runSync(provider, m2))).toBe('invalid_cursor');
  });

  it('duplicates and reorders change delivery on request', async () => {
    const { server, provider } = await bundle('labels');
    const mirror = new Mirror();
    await runSync(provider, mirror, { cursor: null });
    server.chaos.duplicate = true;
    server.chaos.reorder = true;
    for (let i = 0; i < 8; i++) await server.deliver(await fresh(`chaos-${i}`));
    const run = await runSync(provider, mirror, { batchSize: 100 });
    const ids = run.changes.flatMap((c: SyncChange) =>
      c.type === 'message_upsert' ? [c.message.headers.messageId] : [],
    );
    expect(ids.length).toBeGreaterThan(8);
    expect(new Set(ids).size).toBe(8);
    expect(ids).not.toEqual([...ids].sort());
  });
});

describe('provider semantics', () => {
  const owner = async (provider: MockProvider) =>
    (await provider.listIdentities(signal)).find((i) => i.isDefault);

  it('requires a connection', async () => {
    const { provider } = await createMockProvider({ now: NOW, prebuiltDataset: demoPersonal });
    expect(await categoryOf(provider.listMailboxes(signal))).toBe('transient');
  });

  it('rejects sends that do not match a confirmed identity and records Bcc leaks', async () => {
    const { server, provider } = await bundle('folders');
    const id = await owner(provider);
    const base = {
      raw: await fresh('send-checks'),
      envelope: { from: id?.address ?? '', to: ['a@mock-test.example', 'bcc@mock-test.example'] },
      identityKey: id?.key ?? '',
      draftKey: null,
      messageId: '<send-checks@mock-test.example>',
    };
    expect((await provider.send({ ...base, identityKey: 'nope' }, signal)).status).toBe('rejected');
    expect(
      (
        await provider.send(
          { ...base, envelope: { ...base.envelope, from: 'other@mock-test.example' } },
          signal,
        )
      ).status,
    ).toBe('rejected');
    expect(
      (await provider.send({ ...base, envelope: { ...base.envelope, to: [] } }, signal)).status,
    ).toBe('rejected');
    const ok = await provider.send(base, signal);
    expect(ok).toEqual({ status: 'accepted', sentCopy: 'appended' });
    expect(server.sentLog.at(-1)?.envelope.to).toEqual([
      'a@mock-test.example',
      'bcc@mock-test.example',
    ]);
    expect(server.sentLog.at(-1)?.rawHadBccHeader).toBe(false);
    const leaky = await composeMessage({
      messageId: '<leaky@mock-test.example>',
      date: NOW,
      from: { name: null, address: id?.address ?? '' },
      to: [{ name: null, address: 'a@mock-test.example' }],
      bcc: [{ name: null, address: 'bcc@mock-test.example' }],
      keepBcc: true,
      subject: 'Leaky',
      text: 'x',
    });
    await provider.send({ ...base, raw: leaky, messageId: '<leaky@mock-test.example>' }, signal);
    expect(server.sentLog.at(-1)?.rawHadBccHeader).toBe(true);
  });

  it('removes the draft after an accepted send and refuses to delete non-drafts', async () => {
    const { server, provider } = await bundle('labels');
    const id = await owner(provider);
    const draft = await provider.saveDraft(
      { raw: await fresh('draft-send'), replaceKey: null },
      signal,
    );
    await provider.send(
      {
        raw: await fresh('draft-send'),
        envelope: { from: id?.address ?? '', to: ['a@mock-test.example'] },
        identityKey: id?.key ?? '',
        draftKey: draft.key,
        messageId: '<draft-send@mock-test.example>',
      },
      signal,
    );
    expect(server.rowByKey(draft.key)).toBeNull();
    const inboxKey = server.allMessages().find((m) => m.mailboxKeys.includes('INBOX'))?.key ?? '';
    expect(await categoryOf(provider.deleteDraft(inboxKey, signal))).toBe('permanent');
    await expect(provider.deleteDraft('m99999999', signal)).resolves.toBeUndefined();
  });

  it('labels: replies delivered later join the native thread; protected labels are refused', async () => {
    const { server, provider } = await bundle('labels');
    const anyMessage = server.allMessages().find((m) => m.headers.messageId?.includes('@'));
    const reply = await composeMessage({
      messageId: '<thread-join@mock-test.example>',
      date: NOW,
      from: { name: 'Tester', address: 'tester@mock-test.example' },
      to: [{ name: null, address: 'nora.castellan@example.com' }],
      subject: `Re: ${anyMessage?.headers.subject ?? ''}`,
      inReplyTo: anyMessage?.headers.messageId ?? null,
      references: [anyMessage?.headers.messageId ?? ''],
      text: 'joining',
    });
    const key = await server.deliver(reply);
    expect(
      server.toProviderMessage(
        server.rowByKey(key) as NonNullable<ReturnType<MockMailServer['rowByKey']>>,
      ).threadKey,
    ).toBe(anyMessage?.threadKey);
    expect(
      await categoryOf(
        provider.mutate({ type: 'move', keys: [key], toMailboxKey: 'SENT' }, signal),
      ),
    ).toBe('permanent');
    expect(
      await categoryOf(
        provider.mutate({ type: 'move', keys: [key], toMailboxKey: 'Label_999' }, signal),
      ),
    ).toBe('not_found');
  });

  it('mailbox rename, delete and creation are announced through sync', async () => {
    for (const model of ['labels', 'folders'] as const) {
      const { server, provider } = await bundle(model);
      const mirror = new Mirror();
      await runSync(provider, mirror, { cursor: null });
      const user = (await provider.listMailboxes(signal)).find(
        (m) => m.role === null && m.parentKey === null && m.name === 'Travel',
      );
      const members = [...mirror.messages.values()].filter((m) =>
        m.mailboxKeys.includes(user?.key ?? ''),
      ).length;
      expect(members).toBeGreaterThan(0);
      server.renameMailbox(user?.key ?? '', 'Trips');
      const created = server.createMailbox('Ideas');
      let run = await runSync(provider, mirror);
      expect(mirror.mailboxes.get(user?.key ?? '')?.name).toBe('Trips');
      expect(mirror.mailboxes.has(created)).toBe(true);
      expect(run.changes.some((c) => c.type === 'mailbox_upsert')).toBe(true);
      server.deleteMailbox(user?.key ?? '');
      run = await runSync(provider, mirror);
      expect(mirror.mailboxes.has(user?.key ?? '')).toBe(false);
      const removed = run.changes.filter((c) => c.type === 'message_remove').length;
      expect(removed).toBe(model === 'folders' ? members : 0);
      expect(() => server.deleteMailbox(server.roleKey('inbox') ?? '')).toThrow(ProviderError);
    }
  });

  it('waitForChanges is woken by disconnect', async () => {
    const { provider } = await bundle('labels');
    await runSync(provider, new Mirror(), { cursor: null });
    const p = provider.waitForChanges(signal);
    await provider.disconnect();
    expect(await categoryOf(p)).toBe('transient');
  });
});

describe('live demo', () => {
  it('delivers new mail on the virtual clock, deterministically, and stops on request', async () => {
    const run = async () => {
      const clock = new VirtualClock(NOW);
      const { server, provider } = await bundle('labels', 'work', { clock });
      const mirror = new Mirror();
      await runSync(provider, mirror, { cursor: null });
      const stop = server.startLiveDemo({ meanIntervalMs: 60_000 });
      await clock.advanceAsync(10 * 60_000);
      stop();
      await server.idle();
      const before = mirror.messages.size;
      const changes = await runSync(provider, mirror);
      await clock.advanceAsync(10 * 60_000);
      await server.idle();
      const after = await runSync(provider, mirror);
      return {
        delivered: mirror.messages.size - before,
        ids: changes.changes.flatMap((c) =>
          c.type === 'message_upsert' ? [c.message.headers.messageId] : [],
        ),
        afterStop: after.changes.length,
      };
    };
    const a = await run();
    const b = await run();
    expect(a.delivered).toBeGreaterThanOrEqual(5);
    expect(a.ids).toEqual(b.ids);
    expect(a.afterStop).toBe(0);
  });
});

describe('large dataset', () => {
  it('syncs 100 000 messages lazily without materialising rows', async () => {
    const { server, provider, dataset } = await createMockProvider({
      dataset: 'large',
      count: 100_000,
      now: NOW,
      model: 'folders',
    });
    await provider.connect(signal);
    let upserts = 0;
    let maxBatch = 0;
    for await (const batch of provider.sync(
      { cursor: null, since: null, batchSize: 1000 },
      signal,
    )) {
      maxBatch = Math.max(maxBatch, batch.changes.length);
      for (const c of batch.changes) if (c.type === 'message_upsert') upserts++;
    }
    expect(dataset.size).toBe(100_000);
    expect(upserts).toBe(100_000);
    expect(maxBatch).toBeLessThanOrEqual(1000);
    expect(server.snapshot().length).toBeLessThan(5000);
  }, 120_000);
});
