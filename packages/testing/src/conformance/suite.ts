/**
 * The adapter conformance suite. Every ProviderAdapter must pass it, against
 * an in-process fake of its provider. Tests whose capability or control
 * feature is absent are registered as skipped with the reason in the title,
 * never silently left out.
 */
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import {
  type MutationOutcome,
  ProviderCapabilities,
  type ProviderAdapter,
  type ProviderMutation,
  type SyncBatch,
} from '@offtray/contracts';
import { composeMessage } from '../compose';
import { buildConformanceFixture, conformanceMessage } from './fixture';
import type { AdapterConformanceHarness, ConformanceFixture, ConformanceSubject } from './harness';
import { Mirror, runSync } from './mirror';

const DEFAULT_NOW = Date.UTC(2026, 0, 15, 12, 0, 0);

interface Ctx {
  subject: ConformanceSubject;
  adapter: ProviderAdapter;
  fixture: ConformanceFixture;
  signal: AbortSignal;
}

function isProviderError(e: unknown, category?: string): boolean {
  return (
    typeof e === 'object' &&
    e !== null &&
    (e as { name?: unknown }).name === 'ProviderError' &&
    (category === undefined || (e as { category?: unknown }).category === category)
  );
}

async function expectProviderError(p: Promise<unknown>, category: string): Promise<void> {
  let error: unknown = null;
  try {
    await p;
  } catch (e) {
    error = e;
  }
  expect(error, `expected ProviderError('${category}')`).not.toBeNull();
  expect(
    isProviderError(error, category),
    `expected ProviderError('${category}'), got ${String(error)}`,
  ).toBe(true);
}

async function drain(it: AsyncIterable<SyncBatch>): Promise<SyncBatch[]> {
  const out: SyncBatch[] = [];
  for await (const b of it) out.push(b);
  return out;
}

const upsertIds = (batches: SyncBatch[]) =>
  batches.flatMap((b) =>
    b.changes.flatMap((c) =>
      c.type === 'message_upsert' ? [c.message.headers.messageId ?? ''] : [],
    ),
  );

export function defineAdapterConformance(name: string, harness: AdapterConformanceHarness): void {
  const caps = harness.capabilities;
  const features = harness.features ?? {};
  const now = harness.now ?? DEFAULT_NOW;
  const folders = caps.mailboxModel === 'folders';

  /** Registers a test, or a visible skip naming the missing requirement. */
  const test = (
    title: string,
    requirement: { ok: boolean; reason: string } | null,
    fn: () => Promise<void>,
  ) => {
    if (requirement && !requirement.ok)
      it.skip(`${title} [skipped: ${requirement.reason}]`, () => {});
    else it(title, fn);
  };
  const cap = (c: keyof ProviderCapabilities) => ({
    ok: caps[c] === true,
    reason: `requires capability ${c}`,
  });
  const feat = (f: keyof NonNullable<AdapterConformanceHarness['features']>) => ({
    ok: features[f] === true,
    reason: `harness lacks control feature ${f}`,
  });

  describe(`adapter conformance: ${name}`, () => {
    let fixturePromise: Promise<ConformanceFixture> | null = null;
    let ctx: Ctx;
    let mirror: Mirror;

    beforeEach(async () => {
      fixturePromise ??= buildConformanceFixture(now);
      const fixture = await fixturePromise;
      const subject = await harness.createAdapter(fixture);
      ctx = { subject, adapter: subject.adapter, fixture, signal: new AbortController().signal };
      mirror = new Mirror();
      await ctx.adapter.connect(ctx.signal);
    });

    afterEach(async () => {
      await ctx.adapter.disconnect();
      await ctx.subject.dispose?.();
    });

    const fx = (i: number) => ctx.fixture.messages[i] as ConformanceFixture['messages'][number];
    const inboxIds = () =>
      ctx.fixture.messages.filter((m) => m.mailbox === 'inbox').map((m) => m.messageId);
    const keyOf = (messageId: string): string => {
      const m = mirror.byMessageId(messageId)[0];
      if (!m) throw new Error(`message ${messageId} not in mirror`);
      return m.key;
    };
    const initial = () => runSync(ctx.adapter, mirror, { cursor: null, batchSize: 7 });
    const incremental = () => runSync(ctx.adapter, mirror, { batchSize: 7 });
    const mutate = (m: ProviderMutation): Promise<MutationOutcome> =>
      ctx.adapter.mutate(m, ctx.signal);

    /* ------------------------------------------------------- connection */

    test('connect and disconnect are idempotent', null, async () => {
      await ctx.adapter.connect(ctx.signal);
      await ctx.adapter.disconnect();
      await ctx.adapter.disconnect();
      await ctx.adapter.connect(ctx.signal);
      await ctx.adapter.connect(ctx.signal);
      expect((await ctx.adapter.listMailboxes(ctx.signal)).length).toBeGreaterThan(0);
    });

    test('reports exactly the expected, schema-valid capabilities', null, () => {
      const reported = ctx.adapter.capabilities();
      expect(ProviderCapabilities.parse(reported)).toEqual(reported);
      expect(reported).toEqual(caps);
      return Promise.resolve();
    });

    test(
      'mailboxes have unique keys, at most one per role, an inbox and valid parents',
      null,
      async () => {
        const list = await ctx.adapter.listMailboxes(ctx.signal);
        const keys = list.map((m) => m.key);
        expect(new Set(keys).size).toBe(keys.length);
        const roles = list.map((m) => m.role).filter((r) => r !== null);
        expect(new Set(roles).size).toBe(roles.length);
        expect(roles).toContain('inbox');
        for (const m of list) {
          expect(m.kind).toBe(folders ? 'folder' : 'label');
          if (m.parentKey !== null) expect(keys).toContain(m.parentKey);
          expect(m.path.length).toBeGreaterThan(0);
        }
        expect(list.some((m) => m.role === null && m.name === ctx.fixture.userMailboxName)).toBe(
          true,
        );
      },
    );

    test('identities include a confirmed default', null, async () => {
      const ids = await ctx.adapter.listIdentities(ctx.signal);
      expect(ids.filter((i) => i.isDefault)).toHaveLength(1);
      expect(ids.find((i) => i.isDefault)?.providerConfirmed).toBe(true);
      expect(new Set(ids.map((i) => i.key)).size).toBe(ids.length);
    });

    /* ---------------------------------------------------- initial sync */

    test('initial sync delivers every message exactly once within batchSize', null, async () => {
      const run = await runSync(ctx.adapter, mirror, { cursor: null, batchSize: 5 });
      for (const b of run.batches) {
        expect(b.changes.length).toBeLessThanOrEqual(5);
        expect(typeof b.cursor).toBe('string');
      }
      const ids = upsertIds(run.batches);
      for (const m of ctx.fixture.messages) {
        expect(
          ids.filter((id) => id === m.messageId),
          m.messageId,
        ).toHaveLength(1);
      }
      for (const m of ctx.fixture.messages) {
        const got = mirror.byMessageId(m.messageId)[0];
        expect(got?.flags.seen).toBe(m.flags.seen);
        expect(got?.flags.flagged).toBe(m.flags.flagged);
        if (m.mailbox !== 'archive')
          expect(mirror.inRole(m.messageId, m.mailbox), m.messageId).toBe(true);
        else if (caps.archive) {
          expect(mirror.inRole(m.messageId, 'inbox'), m.messageId).toBe(false);
          if (folders) expect(mirror.inRole(m.messageId, 'archive'), m.messageId).toBe(true);
        }
        for (const key of got?.mailboxKeys ?? []) expect(mirror.mailboxes.has(key)).toBe(true);
      }
      if (caps.nativeThreads) {
        const thread = [9, 10, 11].map((i) => mirror.byMessageId(fx(i).messageId)[0]?.threadKey);
        expect(thread[0]).toBeTruthy();
        expect(new Set(thread).size).toBe(1);
      }
      const done = run.batches.map((b) => b.progress?.done ?? 0);
      expect([...done].sort((a, b) => a - b)).toEqual(done);
    });

    test(
      'initial sync resumes from every intermediate cursor without loss or duplication',
      null,
      async () => {
        const full = await drain(
          ctx.adapter.sync({ cursor: null, since: null, batchSize: 4 }, ctx.signal),
        );
        expect(full.length).toBeGreaterThan(2);
        for (let i = 0; i < full.length - 1; i++) {
          const resumed = await drain(
            ctx.adapter.sync(
              { cursor: (full[i] as SyncBatch).cursor, since: null, batchSize: 4 },
              ctx.signal,
            ),
          );
          const ids = [...upsertIds(full.slice(0, i + 1)), ...upsertIds(resumed)];
          for (const m of ctx.fixture.messages) {
            expect(
              ids.filter((id) => id === m.messageId),
              `resume after batch ${i}: ${m.messageId}`,
            ).toHaveLength(1);
          }
        }
      },
    );

    test('initial sync honours since', null, async () => {
      const sorted = ctx.fixture.messages.map((m) => m.receivedAt).sort((a, b) => a - b);
      const since = sorted[Math.floor(sorted.length / 2)] as number;
      const run = await runSync(ctx.adapter, mirror, { cursor: null, batchSize: 50, since });
      const ids = new Set(upsertIds(run.batches));
      for (const m of ctx.fixture.messages)
        expect(ids.has(m.messageId), m.messageId).toBe(m.receivedAt >= since);
    });

    test('mail delivered during the initial sync is not lost', null, async () => {
      const stream = ctx.adapter.sync({ cursor: null, since: null, batchSize: 3 }, ctx.signal);
      const iterator = stream[Symbol.asyncIterator]();
      const first = await iterator.next();
      expect(first.done).toBe(false);
      const fresh = await conformanceMessage({ now, label: 'mid-initial-a' });
      await ctx.subject.control.deliver(fresh.raw);
      const batches = [first.value as SyncBatch];
      for (let r = await iterator.next(); !r.done; r = await iterator.next()) batches.push(r.value);
      for (const b of batches) for (const c of b.changes) mirror.apply(c);
      mirror.cursor = (batches[batches.length - 1] as SyncBatch).cursor;
      // Variant: the engine stops after one batch and resumes from its cursor later.
      const fresh2 = await conformanceMessage({ now, label: 'mid-initial-b' });
      const second = new Mirror();
      const stream2 = ctx.adapter.sync({ cursor: null, since: null, batchSize: 3 }, ctx.signal);
      const it2 = stream2[Symbol.asyncIterator]();
      const b1 = (await it2.next()).value as SyncBatch;
      await it2.return?.(undefined);
      for (const c of b1.changes) second.apply(c);
      second.cursor = b1.cursor;
      await ctx.subject.control.deliver(fresh2.raw);
      await runSync(ctx.adapter, second);
      await incremental();
      expect(mirror.byMessageId(fresh.messageId).length).toBeGreaterThan(0);
      expect(second.byMessageId(fresh2.messageId).length).toBeGreaterThan(0);
      for (const m of ctx.fixture.messages) expect(second.byMessageId(m.messageId).length).toBe(1);
    });

    /* ------------------------------------------------ incremental sync */

    test('incremental sync reports new mail', null, async () => {
      await initial();
      const fresh = await conformanceMessage({ now, label: 'incremental-new' });
      await ctx.subject.control.deliver(fresh.raw);
      const run = await incremental();
      expect(
        run.changes.some(
          (c) => c.type === 'message_upsert' && c.message.headers.messageId === fresh.messageId,
        ),
      ).toBe(true);
      expect(mirror.inRole(fresh.messageId, 'inbox')).toBe(true);
      expect(mirror.byMessageId(fresh.messageId)[0]?.flags.seen).toBe(false);
    });

    test('incremental sync reports external flag changes', null, async () => {
      await initial();
      const target = fx(12);
      await ctx.subject.control.setFlagsExternally(target.messageId, { add: ['seen', 'flagged'] });
      const run = await incremental();
      expect(run.changes.length).toBeGreaterThan(0);
      expect(mirror.byMessageId(target.messageId)[0]?.flags).toMatchObject({
        seen: true,
        flagged: true,
      });
    });

    test('incremental sync reports removals', null, async () => {
      await initial();
      const target = fx(13);
      const key = keyOf(target.messageId);
      await ctx.subject.control.removeExternally(target.messageId);
      const run = await incremental();
      expect(run.changes.some((c) => c.type === 'message_remove' && c.key === key)).toBe(true);
      expect(mirror.byMessageId(target.messageId)).toHaveLength(0);
    });

    test('an idle incremental sync yields no changes', null, async () => {
      await initial();
      await incremental();
      const run = await incremental();
      expect(run.changes).toHaveLength(0);
    });

    test('an invalid cursor raises invalid_cursor', null, async () => {
      await expectProviderError(
        drain(
          ctx.adapter.sync(
            { cursor: 'not-a-valid-cursor', since: null, batchSize: 10 },
            ctx.signal,
          ),
        ),
        'invalid_cursor',
      );
    });

    test(
      'an expired cursor raises invalid_cursor and a fresh sync recovers',
      feat('expireCursor'),
      async () => {
        await initial();
        await ctx.subject.control.expireCursor?.();
        await expectProviderError(incremental(), 'invalid_cursor');
        const recovered = new Mirror();
        await runSync(ctx.adapter, recovered, { cursor: null });
        for (const m of ctx.fixture.messages)
          expect(recovered.byMessageId(m.messageId).length).toBe(1);
      },
    );

    test(
      'a mailbox reset invalidates old keys and re-announces the messages',
      {
        ok: folders && features.resetInbox === true,
        reason: 'requires folders model and control feature resetInbox',
      },
      async () => {
        await initial();
        const oldKey = keyOf(fx(14).messageId);
        await ctx.subject.control.resetInbox?.();
        const run = await incremental();
        const inbox = mirror.roleKey('inbox');
        expect(run.changes.some((c) => c.type === 'mailbox_reset' && c.mailboxKey === inbox)).toBe(
          true,
        );
        for (const id of inboxIds()) expect(mirror.byMessageId(id), id).toHaveLength(1);
        expect(keyOf(fx(14).messageId)).not.toBe(oldKey);
        await expectProviderError(ctx.adapter.fetchRaw(oldKey, ctx.signal), 'not_found');
      },
    );

    /* ----------------------------------------------------------- fetch */

    test('fetchRaw returns the message bytes and leaves flags untouched', null, async () => {
      await initial();
      const target = fx(12);
      expect(target.flags.seen).toBe(false);
      const raw = await ctx.adapter.fetchRaw(keyOf(target.messageId), ctx.signal);
      if ((harness.rawFidelity ?? 'exact') === 'exact') {
        expect(Buffer.from(raw).equals(Buffer.from(target.raw))).toBe(true);
      } else {
        expect(Buffer.from(raw).toString('latin1')).toContain(target.messageId);
      }
      const run = await incremental();
      expect(run.changes).toHaveLength(0);
      expect(mirror.byMessageId(target.messageId)[0]?.flags.seen).toBe(false);
    });

    test('fetchRaw of an unknown key throws not_found', null, async () => {
      await initial();
      const key = keyOf(fx(16).messageId);
      await ctx.subject.control.removeExternally(fx(16).messageId);
      await expectProviderError(ctx.adapter.fetchRaw(key, ctx.signal), 'not_found');
    });

    /* ------------------------------------------------------- mutations */

    test('set_flags is applied, then a noop when repeated', null, async () => {
      await initial();
      const key = keyOf(fx(12).messageId);
      const flagsToSet: Array<'seen' | 'flagged'> = caps.star ? ['seen', 'flagged'] : ['seen'];
      const first = await mutate({ type: 'set_flags', keys: [key], add: flagsToSet, remove: [] });
      expect(first.items).toEqual([expect.objectContaining({ key, status: 'applied' })]);
      const again = await mutate({ type: 'set_flags', keys: [key], add: flagsToSet, remove: [] });
      expect(again.items).toEqual([expect.objectContaining({ key, status: 'noop' })]);
      await incremental();
      expect(mirror.byMessageId(fx(12).messageId)[0]?.flags.seen).toBe(true);
      const off = await mutate({ type: 'set_flags', keys: [key], add: [], remove: ['seen'] });
      expect(off.items[0]?.status).toBe('applied');
    });

    test('archive leaves the inbox, never deletes, and is idempotent', cap('archive'), async () => {
      await initial();
      const id = fx(17).messageId;
      const key = keyOf(id);
      const out = await mutate({ type: 'archive', keys: [key] });
      const item = out.items[0];
      expect(item?.status).toBe('applied');
      if (folders) {
        expect(item?.newKey).toBeTruthy();
        expect(item?.newKey).not.toBe(key);
        expect(item?.newMailboxKey).toBe(mirror.roleKey('archive'));
      }
      await incremental();
      expect(mirror.inRole(id, 'inbox')).toBe(false);
      const copies = mirror.byMessageId(id);
      expect(copies).toHaveLength(1);
      const current = (copies[0] as { key: string }).key;
      if (folders) expect(current).toBe(item?.newKey);
      expect((await ctx.adapter.fetchRaw(current, ctx.signal)).length).toBeGreaterThan(0);
      const again = await mutate({ type: 'archive', keys: [current] });
      expect(again.items[0]?.status).toBe('noop');
    });

    test('restore_to_inbox brings archived mail back', cap('archive'), async () => {
      await initial();
      const id = fx(1).messageId;
      const out = await mutate({ type: 'restore_to_inbox', keys: [keyOf(id)] });
      expect(out.items[0]?.status).toBe('applied');
      await incremental();
      expect(mirror.inRole(id, 'inbox')).toBe(true);
      expect(mirror.byMessageId(id)).toHaveLength(1);
      const again = await mutate({ type: 'restore_to_inbox', keys: [keyOf(id)] });
      expect(again.items[0]?.status).toBe('noop');
    });

    test('trash moves mail to the trash without deleting it', cap('trash'), async () => {
      await initial();
      const id = fx(18).messageId;
      const out = await mutate({ type: 'trash', keys: [keyOf(id)] });
      expect(out.items[0]?.status).toBe('applied');
      await incremental();
      expect(mirror.inRole(id, 'trash')).toBe(true);
      expect(mirror.inRole(id, 'inbox')).toBe(false);
      expect((await ctx.adapter.fetchRaw(keyOf(id), ctx.signal)).length).toBeGreaterThan(0);
      expect((await mutate({ type: 'trash', keys: [keyOf(id)] })).items[0]?.status).toBe('noop');
    });

    test('spam moves mail to junk', cap('spam'), async () => {
      await initial();
      const id = fx(19).messageId;
      const out = await mutate({ type: 'spam', keys: [keyOf(id)] });
      expect(out.items[0]?.status).toBe('applied');
      await incremental();
      expect(mirror.inRole(id, 'junk')).toBe(true);
      expect(mirror.inRole(id, 'inbox')).toBe(false);
      expect((await mutate({ type: 'spam', keys: [keyOf(id)] })).items[0]?.status).toBe('noop');
    });

    test('move to a user mailbox reports the new location', cap('move'), async () => {
      await initial();
      const target = [...mirror.mailboxes.values()].find(
        (m) => m.name === ctx.fixture.userMailboxName,
      );
      expect(target).toBeDefined();
      const id = fx(20).messageId;
      const key = keyOf(id);
      const out = await mutate({ type: 'move', keys: [key], toMailboxKey: target?.key ?? '' });
      const item = out.items[0];
      expect(item?.status).toBe('applied');
      if (folders) {
        expect(item?.newKey).toBeTruthy();
        expect(item?.newMailboxKey).toBe(target?.key);
      }
      await incremental();
      const copies = mirror.byMessageId(id);
      expect(copies).toHaveLength(1);
      expect(copies[0]?.mailboxKeys).toContain(target?.key);
      expect(mirror.inRole(id, 'inbox')).toBe(false);
      expect(
        (await mutate({ type: 'move', keys: [keyOf(id)], toMailboxKey: target?.key ?? '' }))
          .items[0]?.status,
      ).toBe('noop');
    });

    test(
      'labels can be added and removed independently',
      { ok: !folders, reason: 'labels model only' },
      async () => {
        await initial();
        const target = [...mirror.mailboxes.values()].find(
          (m) => m.name === ctx.fixture.userMailboxName,
        );
        const id = fx(21).messageId;
        const key = keyOf(id);
        expect(
          (await mutate({ type: 'add_mailbox', keys: [key], mailboxKey: target?.key ?? '' }))
            .items[0]?.status,
        ).toBe('applied');
        expect(
          (await mutate({ type: 'add_mailbox', keys: [key], mailboxKey: target?.key ?? '' }))
            .items[0]?.status,
        ).toBe('noop');
        await incremental();
        expect(mirror.byMessageId(id)[0]?.mailboxKeys).toEqual(
          expect.arrayContaining([target?.key, mirror.roleKey('inbox')]),
        );
        expect(
          (await mutate({ type: 'remove_mailbox', keys: [key], mailboxKey: target?.key ?? '' }))
            .items[0]?.status,
        ).toBe('applied');
        await incremental();
        expect(mirror.byMessageId(id)[0]?.mailboxKeys).not.toContain(target?.key);
      },
    );

    test(
      'add_mailbox copies into another folder with a new key',
      { ok: folders && caps.copy, reason: 'folders model with capability copy only' },
      async () => {
        await initial();
        const target = [...mirror.mailboxes.values()].find(
          (m) => m.name === ctx.fixture.userMailboxName,
        );
        const id = fx(21).messageId;
        const key = keyOf(id);
        const out = await mutate({
          type: 'add_mailbox',
          keys: [key],
          mailboxKey: target?.key ?? '',
        });
        expect(out.items[0]?.status).toBe('applied');
        expect(out.items[0]?.newKey).toBeTruthy();
        await incremental();
        expect(mirror.byMessageId(id)).toHaveLength(2);
        expect(mirror.inRole(id, 'inbox')).toBe(true);
      },
    );

    test('mutations on a vanished message report not_found, in request order', null, async () => {
      await initial();
      const gone = keyOf(fx(22).messageId);
      const a = keyOf(fx(12).messageId);
      const b = keyOf(fx(14).messageId);
      await ctx.subject.control.removeExternally(fx(22).messageId);
      const out = await mutate({
        type: 'set_flags',
        keys: [a, gone, b],
        add: ['seen'],
        remove: [],
      });
      expect(out.items.map((i) => i.key)).toEqual([a, gone, b]);
      expect(out.items[1]?.status).toBe('not_found');
      expect(out.items[0]?.status).toBe('applied');
      expect(['applied', 'noop']).toContain(out.items[2]?.status);
      if (caps.archive) {
        expect((await mutate({ type: 'archive', keys: [gone] })).items[0]?.status).toBe(
          'not_found',
        );
      }
    });

    const unsupported: Array<{
      cap: keyof ProviderCapabilities;
      mutation: (key: string, mb: string) => ProviderMutation;
    }> = [
      { cap: 'archive', mutation: (key) => ({ type: 'archive', keys: [key] }) },
      { cap: 'trash', mutation: (key) => ({ type: 'trash', keys: [key] }) },
      { cap: 'spam', mutation: (key) => ({ type: 'spam', keys: [key] }) },
      { cap: 'move', mutation: (key, mb) => ({ type: 'move', keys: [key], toMailboxKey: mb }) },
    ];
    for (const u of unsupported) {
      test(
        `a missing ${u.cap} capability throws unsupported and changes nothing`,
        { ok: caps[u.cap] === false, reason: `capability ${u.cap} is present` },
        async () => {
          await initial();
          await incremental();
          const mb =
            [...mirror.mailboxes.values()].find((m) => m.name === ctx.fixture.userMailboxName)
              ?.key ?? '';
          await expectProviderError(mutate(u.mutation(keyOf(fx(12).messageId), mb)), 'unsupported');
          expect((await incremental()).changes).toHaveLength(0);
        },
      );
    }

    test(
      'removing a folder membership throws unsupported (it would be destructive)',
      { ok: folders, reason: 'folders model only' },
      async () => {
        await initial();
        await expectProviderError(
          mutate({
            type: 'remove_mailbox',
            keys: [keyOf(fx(12).messageId)],
            mailboxKey: mirror.roleKey('inbox') ?? '',
          }),
          'unsupported',
        );
        expect((await incremental()).changes).toHaveLength(0);
        expect(mirror.inRole(fx(12).messageId, 'inbox')).toBe(true);
      },
    );

    test(
      'saveDraft without server drafts throws unsupported',
      { ok: !caps.serverDrafts, reason: 'capability serverDrafts is present' },
      async () => {
        const draft = await conformanceMessage({ now, label: 'draft-unsupported' });
        await expectProviderError(
          ctx.adapter.saveDraft({ raw: draft.raw, replaceKey: null }, ctx.signal),
          'unsupported',
        );
      },
    );

    /* ----------------------------------------------------------- abort */

    test('a pre-aborted signal rejects every operation', null, async () => {
      await initial();
      const ac = new AbortController();
      ac.abort();
      const key = keyOf(fx(12).messageId);
      const calls: Array<() => Promise<unknown>> = [
        () => ctx.adapter.listMailboxes(ac.signal),
        () => ctx.adapter.listIdentities(ac.signal),
        () => ctx.adapter.fetchRaw(key, ac.signal),
        () =>
          ctx.adapter.mutate(
            { type: 'set_flags', keys: [key], add: ['seen'], remove: [] },
            ac.signal,
          ),
        () =>
          drain(ctx.adapter.sync({ cursor: mirror.cursor, since: null, batchSize: 5 }, ac.signal)),
        () => drain(ctx.adapter.sync({ cursor: null, since: null, batchSize: 5 }, ac.signal)),
      ];
      if (ctx.adapter.waitForChanges)
        calls.push(() =>
          (ctx.adapter.waitForChanges as (s: AbortSignal) => Promise<void>)(ac.signal),
        );
      for (const call of calls) await expect(call()).rejects.toBeDefined();
      expect((await incremental()).changes).toHaveLength(0);
    });

    test('an abort during a stalled operation rejects promptly', feat('stall'), async () => {
      await initial();
      const release = await (
        ctx.subject.control.stall as NonNullable<typeof ctx.subject.control.stall>
      )('fetchRaw');
      try {
        const ac = new AbortController();
        const pending = ctx.adapter.fetchRaw(keyOf(fx(12).messageId), ac.signal);
        const started = Date.now();
        setTimeout(() => ac.abort(), 10);
        await expect(pending).rejects.toBeDefined();
        expect(Date.now() - started).toBeLessThan(1000);
      } finally {
        release();
      }
    });

    /* ------------------------------------------------------------ send */

    const sendRequest = async (identity: { key: string; address: string }, label: string) => {
      const message = await conformanceMessage({
        now,
        label,
        from: { name: null, address: identity.address },
        to: [{ name: 'Rowan Testbed', address: 'rowan@conformance.example' }],
        subject: `Sent by the conformance suite (${label})`,
      });
      return {
        messageId: message.messageId,
        request: {
          raw: message.raw,
          envelope: {
            from: identity.address,
            to: ['rowan@conformance.example', 'hidden-bcc@conformance.example'],
          },
          identityKey: identity.key,
          draftKey: null,
          messageId: message.messageId,
        },
      };
    };

    test('send is accepted and the Sent copy appears exactly once', null, async () => {
      await initial();
      const identity = (await ctx.adapter.listIdentities(ctx.signal)).find(
        (i) => i.isDefault && i.providerConfirmed,
      );
      expect(identity).toBeDefined();
      const { messageId, request } = await sendRequest(
        identity as { key: string; address: string },
        'send',
      );
      const outcome = await ctx.adapter.send(request, ctx.signal);
      expect(outcome.status).toBe('accepted');
      expect(outcome.sentCopy).toBe(caps.automaticSentCopy ? 'provider' : 'appended');
      await incremental();
      const sentKey = mirror.roleKey('sent');
      const copies = mirror
        .byMessageId(messageId)
        .filter((m) => sentKey !== undefined && m.mailboxKeys.includes(sentKey));
      expect(copies).toHaveLength(1);
      expect(mirror.byMessageId(messageId)).toHaveLength(1);
    });

    test(
      'send hands every envelope recipient (including Bcc) to the provider',
      feat('sentEnvelopes'),
      async () => {
        const identity = (await ctx.adapter.listIdentities(ctx.signal)).find(
          (i) => i.isDefault && i.providerConfirmed,
        );
        const { messageId, request } = await sendRequest(
          identity as { key: string; address: string },
          'bcc',
        );
        expect((await ctx.adapter.send(request, ctx.signal)).status).toBe('accepted');
        const envelopes = await (
          ctx.subject.control.sentEnvelopes as NonNullable<typeof ctx.subject.control.sentEnvelopes>
        )();
        const env = envelopes.find((e) => e.messageId === messageId);
        expect(env?.to).toEqual(
          expect.arrayContaining(['rowan@conformance.example', 'hidden-bcc@conformance.example']),
        );
      },
    );

    test(
      'an unconfirmed identity is rejected and nothing is sent',
      feat('unconfirmedIdentity'),
      async () => {
        await initial();
        const identity = (await ctx.adapter.listIdentities(ctx.signal)).find(
          (i) => !i.providerConfirmed,
        );
        expect(identity, 'the harness must expose an unconfirmed identity').toBeDefined();
        const { messageId, request } = await sendRequest(
          identity as { key: string; address: string },
          'unconfirmed',
        );
        let status: string;
        try {
          status = (await ctx.adapter.send(request, ctx.signal)).status;
        } catch (e) {
          expect(isProviderError(e)).toBe(true);
          status = 'rejected';
        }
        expect(status).toBe('rejected');
        await incremental();
        expect(mirror.byMessageId(messageId)).toHaveLength(0);
        if (features.sentEnvelopes) {
          const envelopes = await (
            ctx.subject.control.sentEnvelopes as NonNullable<
              typeof ctx.subject.control.sentEnvelopes
            >
          )();
          expect(envelopes.some((e) => e.messageId === messageId)).toBe(false);
        }
      },
    );

    /* ---------------------------------------------------------- drafts */

    test('drafts can be saved, replaced and deleted', cap('serverDrafts'), async () => {
      await initial();
      const draftRaw = async (label: string) => {
        const messageId = `<draft-${label}@conformance.example>`;
        const raw = await composeMessage({
          messageId,
          date: now,
          from: ctx.fixture.owner,
          to: [{ name: 'Rowan Testbed', address: 'rowan@conformance.example' }],
          subject: 'Draft from the conformance suite',
          text: `Draft ${label}\n`,
        });
        return { messageId, raw };
      };
      const v1 = await draftRaw('v1');
      const saved = await ctx.adapter.saveDraft({ raw: v1.raw, replaceKey: null }, ctx.signal);
      expect(saved.key).toBeTruthy();
      await incremental();
      expect(mirror.inRole(v1.messageId, 'drafts')).toBe(true);
      const v2 = await draftRaw('v2');
      const replaced = await ctx.adapter.saveDraft(
        { raw: v2.raw, replaceKey: saved.key },
        ctx.signal,
      );
      await incremental();
      expect(mirror.byMessageId(v1.messageId)).toHaveLength(0);
      expect(mirror.inRole(v2.messageId, 'drafts')).toBe(true);
      await ctx.adapter.deleteDraft(replaced.key, ctx.signal);
      await incremental();
      expect(mirror.byMessageId(v2.messageId)).toHaveLength(0);
      await ctx.adapter.deleteDraft(replaced.key, ctx.signal);
    });

    /* ------------------------------------------------------------ push */

    test('waitForChanges resolves on new mail and rejects on abort', cap('push'), async () => {
      expect(typeof ctx.adapter.waitForChanges).toBe('function');
      const wait = (s: AbortSignal) =>
        (ctx.adapter.waitForChanges as (s: AbortSignal) => Promise<void>)(s);
      await initial();
      let resolved = false;
      const ac = new AbortController();
      const pending = wait(ac.signal).then(() => {
        resolved = true;
      });
      await new Promise((r) => setTimeout(r, 20));
      expect(resolved).toBe(false);
      const fresh = await conformanceMessage({ now, label: 'push' });
      await ctx.subject.control.deliver(fresh.raw);
      await pending;
      expect(resolved).toBe(true);
      await incremental();
      const ac2 = new AbortController();
      const second = wait(ac2.signal);
      setTimeout(() => ac2.abort(), 5);
      await expect(second).rejects.toBeDefined();
    });
  });
}
