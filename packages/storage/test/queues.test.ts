import { spawn } from 'node:child_process';
import { join } from 'node:path';
import { fileURLToPath } from 'node:url';
import type { DraftId, IdentityId, OperationId, SessionId } from '@shm/contracts';
import { describe, expect, it } from 'vitest';
import { IdempotencyConflictError, Store, StorageValidationError } from '../src';
import { labelsAccount, msg, openTestStore } from './helpers';

function withIdentity(store: Store) {
  const a = labelsAccount(store);
  const ident = store.accounts.setIdentities(a, [
    { key: 'me', name: 'Me', address: 'me@example.com', isDefault: true, providerConfirmed: true },
  ])[0];
  return { a, identityId: ident?.id as IdentityId };
}

describe('drafts', () => {
  it('optimistic concurrency: a stale revision gets the current draft as a conflict', () => {
    const { store } = openTestStore();
    const { a, identityId } = withIdentity(store);
    const d = store.drafts.create({
      accountId: a,
      kind: 'new',
      identityId,
      content: { subject: 'v1' },
    });
    expect(d.revision).toBe(1);
    const content = {
      identityId,
      to: [],
      cc: [],
      bcc: [],
      subject: 'v2',
      bodyText: 'x',
      bodyHtml: null,
    };
    const ok = store.drafts.update(d.id, 1, content);
    expect(ok.ok && ok.draft.revision).toBe(2);
    const stale = store.drafts.update(d.id, 1, { ...content, subject: 'lost update' });
    expect(stale).toMatchObject({ ok: false, reason: 'conflict' });
    if (!stale.ok && stale.reason === 'conflict') {
      expect(stale.current.subject).toBe('v2');
      expect(stale.current.revision).toBe(2);
    }
    expect(store.drafts.get(d.id)?.subject).toBe('v2');
    expect(store.drafts.update('nope' as DraftId, 1, content)).toEqual({
      ok: false,
      reason: 'not_found',
    });
  });

  it('scopes drafts to their account and validates identity and source message', () => {
    const { store } = openTestStore();
    const { a, identityId } = withIdentity(store);
    const b = labelsAccount(store, 'b');
    const d = store.drafts.create({ accountId: a, kind: 'new', identityId });
    expect(store.drafts.get(d.id, { accountId: b })).toBeNull();
    expect(store.drafts.delete(d.id, { accountId: b })).toBe(false);
    expect(() => store.drafts.create({ accountId: b, kind: 'new', identityId })).toThrow(
      StorageValidationError,
    );
    const foreign = store.messages.upsert(b, msg());
    expect(() =>
      store.drafts.create({
        accountId: a,
        kind: 'reply',
        identityId,
        inReplyToMessageId: foreign.messageId,
      }),
    ).toThrow();
  });

  it('stores attachments as blobs and deletes them with the draft', () => {
    const { store } = openTestStore();
    const { a, identityId } = withIdentity(store);
    const d = store.drafts.create({ accountId: a, kind: 'new', identityId });
    const att = store.drafts.addAttachment(d.id, {
      filename: 'x.bin',
      mimeType: 'application/octet-stream',
      data: Buffer.alloc(600_000, 7),
    });
    expect(store.drafts.get(d.id)?.attachments).toEqual([att]);
    expect(store.drafts.get(d.id)?.revision).toBe(1);
    expect(store.blobs.usage(a)).toEqual({ count: 1, bytes: 600_000 });
    store.drafts.delete(d.id);
    expect(store.blobs.usage(a)).toEqual({ count: 0, bytes: 0 });
  });

  it('a reply draft counts towards its conversation until synced', () => {
    const { store } = openTestStore();
    const { a, identityId } = withIdentity(store);
    const m = store.messages.upsert(a, msg());
    const d = store.drafts.create({
      accountId: a,
      kind: 'reply',
      identityId,
      inReplyToMessageId: m.messageId,
    });
    expect(store.conversations.get(m.conversationId)?.draftCount).toBe(1);
    store.drafts.setSyncState(d.id, 'synced', 'r-123');
    expect(store.conversations.get(m.conversationId)?.draftCount).toBe(0);
    expect(store.drafts.threading(d.id)?.providerDraftKey).toBe('r-123');
  });
});

describe('idempotent operations', () => {
  it('replaying an operation id returns the stored result without re-running', () => {
    const { store } = openTestStore();
    let runs = 0;
    const op = 'op-1' as OperationId;
    const first = store.operations.runOnce(op, 'action', 'fp-1', () => {
      runs++;
      return { status: 'queued', n: 1 };
    });
    const second = store.operations.runOnce(op, 'action', 'fp-1', () => {
      runs++;
      return { status: 'queued', n: 2 };
    });
    expect(runs).toBe(1);
    expect(first).toEqual({ result: { status: 'queued', n: 1 }, replayed: false });
    expect(second).toEqual({ result: { status: 'queued', n: 1 }, replayed: true });
    expect(() => store.operations.runOnce(op, 'action', 'fp-other', () => 1)).toThrow(
      IdempotencyConflictError,
    );
    store.operations.updateResult(op, { status: 'applied' });
    expect(store.operations.get(op)?.result).toEqual({ status: 'applied' });
  });

  it('a failing operation stores nothing and can be retried', () => {
    const { store } = openTestStore();
    const op = 'op-2' as OperationId;
    expect(() =>
      store.operations.runOnce(op, 'action', null, () => {
        throw new Error('boom');
      }),
    ).toThrow('boom');
    expect(store.operations.get(op)).toBeNull();
    expect(store.operations.runOnce(op, 'action', null, () => 42).result).toBe(42);
  });
});

describe('pending mutations', () => {
  it('is FIFO and single-flight per account, with backoff and failure', () => {
    const { store, clock } = openTestStore();
    const { a } = withIdentity(store);
    const b = labelsAccount(store, 'b');
    const conv = store.messages.upsert(a, msg()).conversationId;
    const m1 = store.mutations.enqueue({
      operationId: 'o1' as OperationId,
      accountId: a,
      type: 'archive',
      payload: { keys: ['k'] },
      undo: { type: 'restore_to_inbox' },
      conversationIds: [conv],
    });
    const m2 = store.mutations.enqueue({
      operationId: 'o2' as OperationId,
      accountId: a,
      type: 'star',
      payload: {},
    });
    const mb = store.mutations.enqueue({
      operationId: 'o3' as OperationId,
      accountId: b,
      type: 'star',
      payload: {},
    });
    expect(store.conversations.get(conv)?.pending).toBe(true);

    const c1 = store.mutations.claimNext(a);
    expect(c1?.id).toBe(m1.id);
    expect(c1?.undo).toEqual({ type: 'restore_to_inbox' });
    expect(store.mutations.claimNext(a)).toBeNull(); // single flight
    expect(store.mutations.claimNext(b)?.id).toBe(mb.id); // accounts are independent

    store.mutations.fail(m1.id, { category: 'transient', message: 'timeout' }, clock.now() + 5000);
    expect(store.mutations.claimNext(a)).toBeNull(); // m1 is first and not yet due: m2 waits
    clock.advance(5000);
    const retry = store.mutations.claimNext(a);
    expect(retry).toMatchObject({ id: m1.id, attempts: 2 });
    store.mutations.fail(m1.id, { category: 'permanent', message: 'rejected' }, null);
    expect(store.conversations.get(conv)).toMatchObject({ pending: false, failed: true });
    expect(store.mutations.listFailed(a).map((m) => m.id)).toEqual([m1.id]);
    expect(store.mutations.claimNext(a)?.id).toBe(m2.id);
    store.mutations.complete(m2.id);
    expect(store.mutations.counts(a)).toEqual({ queued: 0, inFlight: 0, failed: 1 });
    expect(() => store.mutations.complete(m2.id)).toThrow(StorageValidationError);
    expect(store.sync.getState(a)).toMatchObject({ pendingMutations: 0, failedMutations: 1 });
  });

  it('in-flight mutations return to the queue after a restart', () => {
    const { store, dataDir, key } = openTestStore();
    const { a } = withIdentity(store);
    store.mutations.enqueue({
      operationId: 'o1' as OperationId,
      accountId: a,
      type: 'x',
      payload: {},
    });
    expect(store.mutations.claimNext(a)).not.toBeNull();
    store.close();
    const again = Store.open({ dataDir, key });
    expect(again.mutations.recoverInFlight()).toBe(1);
    expect(again.mutations.claimNext(a)?.attempts).toBe(2);
    again.close();
  });
});

describe('send jobs', () => {
  function job(store: Store, a: ReturnType<typeof withIdentity>['a'], key: string, sendAt: number) {
    return store.outbox.create({
      idempotencyKey: key as OperationId,
      accountId: a,
      draftId: null,
      sendAt,
      status: 'undo_window',
      subject: 'Synthetic',
      recipientCount: 1,
    });
  }

  it('is idempotent by key and follows the state machine', () => {
    const { store, clock } = openTestStore();
    const { a } = withIdentity(store);
    const first = job(store, a, 'send-1', clock.now() + 10_000);
    const replay = job(store, a, 'send-1', clock.now() + 99_000);
    expect(replay.replayed).toBe(true);
    expect(replay.job.id).toBe(first.job.id);
    expect(store.outbox.claimDue()).toBeNull(); // still inside the undo window
    expect(store.conversations.counts().unified.scheduled).toBe(1);
    clock.advance(10_000);
    const claimed = store.outbox.claimDue();
    expect(claimed?.status).toBe('sending');
    expect(store.outbox.cancel(first.job.id)).toBeNull(); // too late to undo
    expect(() => store.outbox.markSent(first.job.id, 'wrong-token')).toThrow(
      StorageValidationError,
    );
    const sent = store.outbox.markSent(first.job.id, claimed?.claimToken ?? '');
    expect(sent.status).toBe('sent');
    // Undo inside the window.
    const second = job(store, a, 'send-2', clock.now() + 10_000);
    expect(store.outbox.cancel(second.job.id)?.status).toBe('cancelled');
    expect(store.outbox.claimDue(clock.now() + 60_000)).toBeNull();
  });

  it('exactly one of two connections wins a claim', () => {
    const { store, dataDir, key, clock } = openTestStore();
    const { a } = withIdentity(store);
    job(store, a, 'only', clock.now());
    const other = Store.open({ dataDir, key });
    const r1 = store.outbox.claimDue(clock.now());
    const r2 = other.outbox.claimDue(clock.now());
    expect([r1, r2].filter(Boolean)).toHaveLength(1);
    other.close();
  });

  it('under real multi-process contention every job is claimed exactly once', async () => {
    const { store, dataDir, key, clock } = openTestStore();
    const { a } = withIdentity(store);
    const jobs = 60;
    for (let i = 0; i < jobs; i++) job(store, a, `race-${i}`, clock.now() - 1000);
    store.checkpoint();
    const worker = fileURLToPath(new URL('./fixtures/claim-worker.ts', import.meta.url));
    const startAt = Date.now() + 1500;
    const runs = Array.from(
      { length: 4 },
      () =>
        new Promise<string[]>((resolve, reject) => {
          const child = spawn(process.execPath, ['--import', 'tsx', worker], {
            cwd: join(fileURLToPath(new URL('.', import.meta.url)), '..'),
            stdio: ['pipe', 'pipe', 'pipe'],
          });
          let out = '';
          let err = '';
          child.stdout.on('data', (d: Buffer) => (out += d.toString()));
          child.stderr.on('data', (d: Buffer) => (err += d.toString()));
          child.on('error', reject);
          child.on('close', (code) => {
            if (code === 0) resolve(JSON.parse(out) as string[]);
            else reject(new Error(`worker exited ${String(code)}: ${err.slice(0, 500)}`));
          });
          child.stdin.end(
            `${JSON.stringify({ dataDir, keyHex: key.toString('hex'), startAt, now: clock.now() })}\n`,
          );
        }),
    );
    const results = await Promise.all(runs);
    const all = results.flat();
    expect(all).toHaveLength(jobs);
    expect(new Set(all).size).toBe(jobs);
    // The workers really contended: several of them won jobs.
    expect(results.filter((r) => r.length > 0).length).toBeGreaterThanOrEqual(2);
  }, 60_000);

  it('after a crash, jobs stuck in sending become unknown and are never auto-retried', () => {
    const { store, dataDir, key, clock } = openTestStore();
    const { a } = withIdentity(store);
    const j = job(store, a, 'crash', clock.now());
    expect(store.outbox.claimDue(clock.now())?.status).toBe('sending');
    store.close(); // the process "dies" before recording the outcome
    const again = Store.open({ dataDir, key });
    const recovered = again.outbox.recoverInterrupted();
    expect(recovered.map((r) => [r.id, r.status, r.errorCategory])).toEqual([
      [j.job.id, 'unknown', 'ambiguous'],
    ]);
    expect(again.outbox.claimDue(clock.now() + 3600_000)).toBeNull();
    expect(() => again.outbox.retryFailed(j.job.id)).toThrow(StorageValidationError);
    expect(again.outbox.resolveUnknown(j.job.id, 'sent').status).toBe('sent');
    again.close();
  });

  it('a definite failure can be retried only explicitly', () => {
    const { store, clock } = openTestStore();
    const { a } = withIdentity(store);
    const j = job(store, a, 'fail', clock.now());
    const c = store.outbox.claimDue(clock.now());
    store.outbox.markFailed(j.job.id, c?.claimToken ?? '', {
      category: 'permanent',
      message: 'rejected',
    });
    expect(store.outbox.claimDue(clock.now() + 10_000)).toBeNull();
    expect(store.outbox.retryFailed(j.job.id).status).toBe('scheduled');
    expect(store.outbox.claimDue(clock.now() + 10_000)?.attempts).toBe(2);
  });
});

describe('snoozes', () => {
  it('due snoozes are listed after a restart, including ones that came due while down', () => {
    const { store, dataDir, key, clock } = openTestStore();
    const { a } = withIdentity(store);
    const c1 = store.messages.upsert(a, msg()).conversationId;
    const c2 = store.messages.upsert(a, msg()).conversationId;
    store.snoozes.snooze(c1, clock.now() + 3600_000, 'America/New_York');
    store.snoozes.snooze(c2, clock.now() + 48 * 3600_000, 'UTC');
    expect(store.snoozes.listDue()).toEqual([]);
    store.close();
    const later = clock.now() + 2 * 3600_000;
    const again = Store.open({ dataDir, key, clock: () => later });
    const due = again.snoozes.listDue();
    expect(due.map((s) => [s.conversationId, s.timezone])).toEqual([[c1, 'America/New_York']]);
    expect(again.conversations.list({ view: 'inbox' }).items.map((i) => i.id)).toContain(c1);
    expect(again.snoozes.markWoken(due[0]?.id ?? '')).toBe(true);
    expect(again.snoozes.listDue()).toEqual([]);
    expect(again.conversations.list({ view: 'snoozed' }).items.map((i) => i.id)).toEqual([c2]);
    expect(again.snoozes.cancel(c2)).toBe(true);
    expect(again.conversations.list({ view: 'snoozed' }).items).toEqual([]);
    again.close();
  });
});

describe('sessions and preferences', () => {
  it('sessions store hashes only and support the SessionStore port', () => {
    const { store } = openTestStore();
    const rec = {
      id: 's1' as SessionId,
      tokenHash: 'h'.repeat(64),
      kind: 'browser' as const,
      deviceName: 'Phone',
      createdAt: 1,
      lastSeenAt: 1,
      expiresAt: 100,
    };
    store.sessions.insert(rec);
    store.sessions.insert({
      ...rec,
      id: 's2' as SessionId,
      tokenHash: 'g'.repeat(64),
      expiresAt: 1000,
    });
    expect(store.sessions.findByTokenHash('h'.repeat(64))?.id).toBe('s1');
    store.sessions.touch('s1' as SessionId, 50);
    expect(store.sessions.findById('s1' as SessionId)?.lastSeenAt).toBe(50);
    expect(store.sessions.deleteExpired(100)).toBe(1);
    expect(store.sessions.list().map((s) => s.id)).toEqual(['s2']);
    expect(store.sessions.deleteAll('s2' as SessionId)).toBe(0);
    expect(store.sessions.deleteAll()).toBe(1);
    expect(() => store.sessions.insert({ ...rec, tokenHash: 'short' })).toThrow(
      StorageValidationError,
    );
  });

  it('preferences default, patch and validate', () => {
    const { store } = openTestStore();
    expect(store.preferences.get().theme).toBe('system');
    const p = store.preferences.patch({ theme: 'dark', undoSendSeconds: 20 });
    expect(p).toMatchObject({ theme: 'dark', undoSendSeconds: 20, remoteImages: 'ask' });
    expect(() => store.preferences.patch({ undoSendSeconds: 500 })).toThrow(StorageValidationError);
    expect(store.preferences.get().undoSendSeconds).toBe(20);
  });

  it('security events are appended and bounded', () => {
    const { store } = openTestStore();
    store.securityEvents.append('bootstrap_failed', { detail: { reason: 'x'.repeat(1000), n: 1 } });
    const [e] = store.securityEvents.list();
    expect(e?.type).toBe('bootstrap_failed');
    expect(String(e?.detail.reason).length).toBe(200);
    expect(() => store.securityEvents.append('Bad Type')).toThrow(StorageValidationError);
  });
});
