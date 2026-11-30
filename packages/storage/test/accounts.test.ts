import type { IdentityId, OperationId } from '@shm/contracts';
import { describe, expect, it } from 'vitest';
import { StorageValidationError } from '../src';
import { CAPS, labelsAccount, msg, openRaw, openTestStore } from './helpers';

const EMPTY_FILTER = {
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

describe('accounts', () => {
  it('maps onto the contracts Account', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store, 'alpha');
    store.accounts.setIdentities(a, [
      {
        key: 'p',
        name: 'Alpha',
        address: 'alpha@example.com',
        isDefault: true,
        providerConfirmed: true,
      },
      {
        key: 's',
        name: 'Alias',
        address: 'alias@example.com',
        isDefault: false,
        providerConfirmed: false,
      },
    ]);
    const acct = store.accounts.toAccount(a);
    expect(acct).toMatchObject({
      id: a,
      provider: 'mock',
      displayName: 'alpha',
      emailAddress: 'alpha@example.com',
      colorIndex: 0,
      capabilities: CAPS,
    });
    expect(acct?.identities.map((i) => i.address)).toEqual([
      'alpha@example.com',
      'alias@example.com',
    ]);
    expect(store.accounts.update(a, { paused: true, colorIndex: 3 })).toMatchObject({
      paused: true,
      colorIndex: 3,
    });
  });

  it('refuses credentials in the provider config', () => {
    const { store } = openTestStore();
    expect(() =>
      store.accounts.create({
        provider: 'imap-smtp',
        presetId: null,
        displayName: 'x',
        emailAddress: 'x@example.org',
        capabilities: CAPS,
        config: { imap: { host: 'imap.example.org', password: 'nope' } },
      }),
    ).toThrow(StorageValidationError);
  });

  it('deleting an account purges messages, bodies, blobs, FTS rows, cursors, drafts and more', () => {
    const { store, dataDir, key } = openTestStore();
    const a = labelsAccount(store, 'doomed');
    const b = labelsAccount(store, 'survivor');
    const ident = store.accounts.setIdentities(a, [
      {
        key: 'p',
        name: 'D',
        address: 'doomed@example.com',
        isDefault: true,
        providerConfirmed: true,
      },
    ])[0];
    const canary = 'PURGECANARY' + Math.random().toString(36).slice(2);
    const ids = [];
    for (let i = 0; i < 20; i++) {
      const r = store.messages.upsert(a, msg({ h: { subject: `${canary} ${i}` } }));
      store.messages.putBody(r.messageId, {
        text: `${canary} body`,
        html: `<b>${canary}</b>`,
        rawHeaders: 'X: 1',
      });
      const blob = store.blobs.put(Buffer.from(`${canary} raw`), {
        accountId: a,
        kind: 'raw_message',
      });
      store.messages.setRawBlob(r.messageId, blob);
      ids.push(r);
    }
    const first = ids[0];
    if (!first) throw new Error('unreachable');
    store.conversations.setPinned(first.conversationId, true);
    store.snoozes.snooze(first.conversationId, Date.now() + 1e9, 'UTC');
    const d = store.drafts.create({
      accountId: a,
      kind: 'new',
      identityId: ident?.id as IdentityId,
    });
    store.drafts.addAttachment(d.id, {
      filename: 'f',
      mimeType: 'text/plain',
      data: Buffer.from(canary),
    });
    store.mutations.enqueue({
      operationId: 'op' as OperationId,
      accountId: a,
      type: 'archive',
      payload: {},
      conversationIds: [first.conversationId],
    });
    store.outbox.create({
      idempotencyKey: 'send' as OperationId,
      accountId: a,
      draftId: d.id,
      sendAt: Date.now(),
      status: 'scheduled',
      subject: canary,
      recipientCount: 1,
    });
    store.sync.setCursor(a, 'cursor-a');
    const kept = store.messages.upsert(b, msg({ h: { subject: `${canary} survivor` } }));
    store.messages.putBody(kept.messageId, {
      text: `${canary} survivor body`,
      html: null,
      rawHeaders: null,
    });

    const search = () =>
      store.search
        .search({ ...EMPTY_FILTER, text: [canary] }, { limit: 100 })
        .items.map((i) => i.accountId);
    expect(search().filter((x) => x === a)).toHaveLength(20);

    expect(store.accounts.delete(a)).toBe(true);
    const raw = openRaw(dataDir, key);
    const count = (sql: string) => (raw.prepare(sql).get() as { n: number }).n;
    expect(store.accounts.get(a)).toBeNull();
    expect(search()).toEqual([b]);
    expect(store.blobs.usage(a)).toEqual({ count: 0, bytes: 0 });
    expect(store.blobs.usage()).toEqual({ count: 0, bytes: 0 });
    expect(store.sync.getCursor(a)).toBeNull();
    expect(store.drafts.list(a)).toEqual([]);
    expect(store.outbox.list({ accountId: a, includeFinished: true })).toEqual([]);
    expect(store.mutations.counts(a)).toEqual({ queued: 0, inFlight: 0, failed: 0 });
    expect(store.snoozes.listActive(a)).toEqual([]);
    expect(store.mailboxes.list(a)).toEqual([]);
    expect(store.conversations.list({ view: 'all' }).items.map((i) => i.accountId)).toEqual([b]);
    expect(count('SELECT count(*) AS n FROM messages')).toBe(1);
    expect(count('SELECT count(*) AS n FROM message_bodies')).toBe(1);
    expect(count('SELECT count(*) AS n FROM conversations')).toBe(1);
    expect(count('SELECT count(*) AS n FROM message_tombstones')).toBe(0);
    expect(count('SELECT count(*) AS n FROM conversation_meta')).toBe(0);
    expect(count('SELECT count(*) AS n FROM draft_attachments')).toBe(0);
    expect(count('SELECT count(*) AS n FROM blobs.blob_chunks')).toBe(0);
    // FTS: no row for the purged account can match any term.
    expect(count(`SELECT count(*) AS n FROM messages_fts WHERE messages_fts MATCH '"body"'`)).toBe(
      1,
    );
    raw.close();
    expect(store.accounts.delete(a)).toBe(false);
  });
});
