import type { MutationItemOutcome } from '@shm/contracts';
import { syntheticMessage } from '@shm/testing-protocols';
import { afterEach, describe, expect, it } from 'vitest';
import { mailboxKey, messageKey } from '../src';
import { collect, createHarness, signal, type Harness, like } from './harness';

const harnesses: Harness[] = [];
async function harness(options: Parameters<typeof createHarness>[0] = {}): Promise<Harness> {
  const h = await createHarness(options);
  harnesses.push(h);
  return h;
}

afterEach(async () => {
  for (const h of harnesses.splice(0)) {
    expect(h.imap.flagSettingFetches()).toEqual([]);
    expect(h.imap.globalExpunges()).toEqual([]);
    await h.close();
  }
});

const NO_MOVE = [
  'IMAP4rev1',
  'AUTH=PLAIN',
  'UIDPLUS',
  'CONDSTORE',
  'IDLE',
  'SPECIAL-USE',
  'ENABLE',
  'NAMESPACE',
];
const NO_MOVE_NO_UIDPLUS = ['IMAP4rev1', 'AUTH=PLAIN', 'CONDSTORE', 'IDLE', 'SPECIAL-USE'];

async function inboxKeys(
  h: Harness,
  count: number,
): Promise<{ adapter: ReturnType<Harness['createAdapter']>; keys: string[] }> {
  for (let i = 0; i < count; i++) {
    h.imap.addMessage('INBOX', syntheticMessage({ subject: `m${i}` }));
  }
  const adapter = h.createAdapter();
  const batches = await collect(adapter, { cursor: null });
  const keys = batches
    .flatMap((b) => b.changes)
    .flatMap((c) => (c.type === 'message_upsert' ? [c.message.key] : []))
    .sort();
  return { adapter, keys };
}

const byKey = (
  items: MutationItemOutcome[],
  key: string | undefined,
): MutationItemOutcome | undefined => items.find((i) => i.key === key);

describe('set_flags', () => {
  it('applies with silent UID STORE, is idempotent, and reports missing messages', async () => {
    const h = await harness();
    const { adapter, keys } = await inboxKeys(h, 3);
    const [a, b, c] = keys;
    h.imap.removeMessage('INBOX', 3);
    const first = await adapter.mutate(
      { type: 'set_flags', keys: [a ?? '', b ?? '', c ?? ''], add: ['seen'], remove: [] },
      signal(),
    );
    expect(byKey(first.items, a)?.status).toBe('applied');
    expect(byKey(first.items, c)?.status).toBe('not_found');
    expect(h.imap.messages('INBOX').every((m) => m.flags.has('\\Seen'))).toBe(true);
    expect(h.imap.commands('UID STORE').every((cmd) => /\+FLAGS\.SILENT/.test(cmd.args))).toBe(
      true,
    );
    const again = await adapter.mutate(
      { type: 'set_flags', keys: [a ?? ''], add: ['seen'], remove: [] },
      signal(),
    );
    expect(again.items).toEqual([{ key: a, status: 'noop' }]);
    const unflag = await adapter.mutate(
      { type: 'set_flags', keys: [a ?? ''], add: ['flagged'], remove: ['seen'] },
      signal(),
    );
    expect(unflag.items[0]?.status).toBe('applied');
    expect([...(h.imap.messages('INBOX')[0]?.flags ?? [])]).toEqual(['\\Flagged']);
  });

  it('treats a key from an old UIDVALIDITY as not_found', async () => {
    const h = await harness();
    const { adapter, keys } = await inboxKeys(h, 1);
    h.imap.bumpUidValidity('INBOX');
    const result = await adapter.mutate(
      { type: 'set_flags', keys, add: ['seen'], remove: [] },
      signal(),
    );
    expect(result.items).toEqual([{ key: keys[0], status: 'not_found' }]);
  });
});

describe('moves', () => {
  it('archives with UID MOVE and returns the new key from COPYUID', async () => {
    const h = await harness();
    const { adapter, keys } = await inboxKeys(h, 2);
    const result = await adapter.mutate({ type: 'archive', keys }, signal());
    expect(result.items).toEqual([
      {
        key: keys[0],
        status: 'applied',
        newMailboxKey: mailboxKey('Archive'),
        newKey: like(/^QXJjaGl2ZQ:\d+:1$/),
      },
      {
        key: keys[1],
        status: 'applied',
        newMailboxKey: mailboxKey('Archive'),
        newKey: like(/:2$/),
      },
    ]);
    expect(h.imap.messages('INBOX')).toHaveLength(0);
    expect(h.imap.messages('Archive')).toHaveLength(2);
    expect(h.imap.commands('UID MOVE')).toHaveLength(1);
    // Retrying with the old keys: the messages are gone from the source folder.
    const retry = await adapter.mutate({ type: 'archive', keys }, signal());
    expect(retry.items.map((i) => i.status)).toEqual(['not_found', 'not_found']);
    // Already in the target folder: noop.
    const newKey = result.items[0]?.newKey ?? '';
    const noop = await adapter.mutate({ type: 'archive', keys: [newKey] }, signal());
    expect(noop.items).toEqual([{ key: newKey, status: 'noop' }]);
    const restored = await adapter.mutate({ type: 'restore_to_inbox', keys: [newKey] }, signal());
    expect(restored.items[0]).toMatchObject({
      status: 'applied',
      newMailboxKey: mailboxKey('INBOX'),
    });
  });

  it('trash and spam move to their folders and never delete', async () => {
    const h = await harness();
    const { adapter, keys } = await inboxKeys(h, 2);
    await adapter.mutate({ type: 'trash', keys: [keys[0] ?? ''] }, signal());
    await adapter.mutate({ type: 'spam', keys: [keys[1] ?? ''] }, signal());
    expect(h.imap.messages('Trash')).toHaveLength(1);
    expect(h.imap.messages('Junk')).toHaveLength(1);
    expect(h.imap.commands('UID EXPUNGE')).toHaveLength(0);
  });

  it('moves to an explicit folder and fails cleanly for an unknown one', async () => {
    const h = await harness();
    h.imap.createFolder('Receipts');
    const { adapter, keys } = await inboxKeys(h, 1);
    const ok = await adapter.mutate(
      { type: 'move', keys, toMailboxKey: mailboxKey('Receipts') },
      signal(),
    );
    expect(ok.items[0]).toMatchObject({ status: 'applied', newMailboxKey: mailboxKey('Receipts') });
    const missing = await adapter.mutate(
      { type: 'move', keys: [ok.items[0]?.newKey ?? ''], toMailboxKey: mailboxKey('Nope') },
      signal(),
    );
    expect(missing.items[0]).toMatchObject({ status: 'failed', error: { category: 'not_found' } });
  });

  it('without MOVE uses UID COPY + \\Deleted + UID EXPUNGE of exactly those UIDs', async () => {
    const h = await harness({ capabilities: NO_MOVE });
    const { adapter, keys } = await inboxKeys(h, 3);
    // An unrelated message already flagged \Deleted by another client must survive.
    h.imap.setFlags('INBOX', 3, ['\\Deleted']);
    const result = await adapter.mutate({ type: 'archive', keys: [keys[0] ?? ''] }, signal());
    expect(result.items[0]).toMatchObject({ status: 'applied', newKey: like(/:1$/) });
    expect(h.imap.commands('UID COPY')).toHaveLength(1);
    expect(h.imap.commands('UID EXPUNGE').map((c) => c.args)).toEqual(['1']);
    expect(h.imap.messages('INBOX').map((m) => m.uid)).toEqual([2, 3]);
    expect(h.imap.messages('Archive')).toHaveLength(1);
  });

  it('without MOVE and UIDPLUS refuses with unsupported instead of a global EXPUNGE', async () => {
    const h = await harness({ capabilities: NO_MOVE_NO_UIDPLUS });
    h.imap.createFolder('Receipts');
    const { adapter, keys } = await inboxKeys(h, 2);
    h.imap.setFlags('INBOX', 2, ['\\Deleted']);
    const result = await adapter.mutate(
      { type: 'move', keys: [keys[0] ?? ''], toMailboxKey: mailboxKey('Receipts') },
      signal(),
    );
    expect(result.items[0]).toMatchObject({ status: 'failed', error: { category: 'unsupported' } });
    const trash = await adapter.mutate({ type: 'trash', keys: [keys[0] ?? ''] }, signal());
    expect(trash.items[0]).toMatchObject({ status: 'failed', error: { category: 'unsupported' } });
    expect(h.imap.messages('INBOX')).toHaveLength(2);
    expect(h.imap.commands('UID COPY')).toHaveLength(0);
    expect(h.imap.commands('UID STORE')).toHaveLength(0);
  });

  it('without COPYUID reports the move honestly without a new key', async () => {
    const h = await harness({ capabilities: ['IMAP4rev1', 'AUTH=PLAIN', 'MOVE', 'SPECIAL-USE'] });
    const { adapter, keys } = await inboxKeys(h, 1);
    const result = await adapter.mutate({ type: 'archive', keys }, signal());
    expect(result.items).toEqual([
      { key: keys[0], status: 'applied', newMailboxKey: mailboxKey('Archive') },
    ]);
  });

  it('reports a missing archive folder as unsupported', async () => {
    const h = await harness();
    h.imap.deleteFolder('Archive');
    const { adapter, keys } = await inboxKeys(h, 1);
    expect(adapter.capabilities().archive).toBe(false);
    const result = await adapter.mutate({ type: 'archive', keys }, signal());
    expect(result.items[0]).toMatchObject({ status: 'failed', error: { category: 'unsupported' } });
    expect(h.imap.messages('INBOX')).toHaveLength(1);
  });

  it('rejects label operations as unsupported', async () => {
    const h = await harness();
    const { adapter, keys } = await inboxKeys(h, 1);
    const result = await adapter.mutate(
      { type: 'add_mailbox', keys, mailboxKey: mailboxKey('Archive') },
      signal(),
    );
    expect(result.items[0]).toMatchObject({ status: 'failed', error: { category: 'unsupported' } });
  });
});

describe('drafts', () => {
  const draft = (subject: string): Uint8Array =>
    new TextEncoder().encode(
      syntheticMessage({ subject, messageId: `<${subject.replace(/\s/g, '-')}@example.test>` }),
    );

  it('saves with \\Draft, replaces (append new, then remove old by UID) and deletes', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    const first = await adapter.saveDraft({ raw: draft('draft one'), replaceKey: null }, signal());
    expect(h.imap.messages('Drafts')[0]?.flags.has('\\Draft')).toBe(true);
    const second = await adapter.saveDraft(
      { raw: draft('draft two'), replaceKey: first.key },
      signal(),
    );
    expect(second.key).not.toBe(first.key);
    expect(h.imap.messages('Drafts').map((m) => m.uid)).toEqual([2]);
    const commands = h.imap.commands().map((c) => c.command);
    expect(commands.lastIndexOf('APPEND')).toBeLessThan(commands.lastIndexOf('UID EXPUNGE'));
    await adapter.deleteDraft(second.key, signal());
    expect(h.imap.messages('Drafts')).toHaveLength(0);
    await adapter.deleteDraft(second.key, signal()); // idempotent
  });

  it('locates the draft by Message-ID when APPENDUID is unavailable', async () => {
    const h = await harness({ capabilities: ['IMAP4rev1', 'AUTH=PLAIN', 'MOVE', 'SPECIAL-USE'] });
    const adapter = h.createAdapter();
    const saved = await adapter.saveDraft({ raw: draft('no uidplus'), replaceKey: null }, signal());
    const uidValidity = h.imap.store.requireFolder('Drafts').uidValidity;
    expect(saved.key).toBe(messageKey('Drafts', uidValidity, 1));
    // Without UIDPLUS a draft is removed by moving it to Trash, never by EXPUNGE.
    await adapter.deleteDraft(saved.key, signal());
    expect(h.imap.messages('Drafts')).toHaveLength(0);
    expect(h.imap.messages('Trash')).toHaveLength(1);
  });

  it('refuses to delete a non-draft through deleteDraft', async () => {
    const h = await harness();
    const { adapter, keys } = await inboxKeys(h, 1);
    await expect(adapter.deleteDraft(keys[0] ?? '', signal())).rejects.toMatchObject({
      category: 'conflict',
    });
    expect(h.imap.messages('INBOX')).toHaveLength(1);
  });
});
