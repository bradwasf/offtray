import type { IdentityId, OperationId } from '@shm/contracts';
import { describe, expect, it } from 'vitest';
import { foldersAccount, labelsAccount, msg, openTestStore } from './helpers';

describe('threading and conversation assignment', () => {
  it('groups by provider thread key within an account only', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store, 'a');
    const b = labelsAccount(store, 'b');
    const m1 = store.messages.upsert(a, msg({ threadKey: 't1' }));
    const m2 = store.messages.upsert(a, msg({ threadKey: 't1' }));
    const m3 = store.messages.upsert(b, msg({ threadKey: 't1' }));
    expect(m2.conversationId).toBe(m1.conversationId);
    expect(m3.conversationId).not.toBe(m1.conversationId);
    expect(store.conversations.findByThreadKey(a, 't1')).toBe(m1.conversationId);
    expect(store.conversations.get(m1.conversationId)?.messageCount).toBe(2);
  });

  it('threads by Message-ID / In-Reply-To / References, including child-before-parent, and merges bridges', () => {
    const { store } = openTestStore();
    const f = foldersAccount(store);
    const other = foldersAccount(store, 'other');
    const child = store.messages.upsert(
      f,
      msg({ h: { messageId: '<child@example.com>', inReplyTo: '<root@example.com>' } }),
    );
    const root = store.messages.upsert(f, msg({ h: { messageId: '<root@example.com>' } }));
    expect(root.conversationId).toBe(child.conversationId);
    // A separate thread...
    const lone = store.messages.upsert(f, msg({ h: { messageId: '<lone@example.com>' } }));
    expect(lone.conversationId).not.toBe(root.conversationId);
    // ...joined by a message that references both: conversations merge.
    const bridge = store.messages.upsert(
      f,
      msg({
        h: {
          messageId: '<bridge@example.com>',
          inReplyTo: '<lone@example.com>',
          references: ['<root@example.com>', '<lone@example.com>'],
        },
      }),
    );
    // The oldest conversation survives; the other is merged into it and deleted.
    expect(bridge.conversationId).toBe(root.conversationId);
    expect(store.conversations.get(bridge.conversationId)?.messageCount).toBe(4);
    expect(store.conversations.get(lone.conversationId)).toBeNull();
    // Same Message-ID in another account never joins.
    const foreign = store.messages.upsert(other, msg({ h: { messageId: '<root@example.com>' } }));
    expect(foreign.conversationId).not.toBe(root.conversationId);
    expect(store.conversations.findByMessageIds(other, ['<child@example.com>'])).toEqual([]);
  });

  it('merging keeps pins, priority, snoozes and drafts', () => {
    const { store, clock } = openTestStore();
    const f = foldersAccount(store);
    const x = store.messages.upsert(f, msg()).conversationId;
    const y = store.messages.upsert(f, msg()).conversationId;
    store.conversations.setPinned(y, true);
    store.conversations.setPriority(y, 'high');
    store.snoozes.snooze(y, clock.now() + 1000_000, 'UTC');
    store.conversations.merge(f, x, [y]);
    const s = store.conversations.get(x);
    expect(s).toMatchObject({ messageCount: 2, pinned: true, priority: 'high' });
    expect(s?.snoozedUntil).not.toBeNull();
    expect(store.conversations.get(y)).toBeNull();
    const c = foldersAccount(store, 'c');
    const z = store.messages.upsert(c, msg()).conversationId;
    expect(() => store.conversations.merge(f, x, [z])).toThrow();
  });
});

describe('atomic sync batches', () => {
  it('commits changes and the cursor together, or neither', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    store.sync.commitBatch(a, 'cursor-1', () => {
      store.messages.upsert(a, msg({ key: 'b1' }));
    });
    expect(store.sync.getCursor(a)).toBe('cursor-1');
    expect(() =>
      store.sync.commitBatch(a, 'cursor-2', () => {
        store.messages.upsert(a, msg({ key: 'b2' }));
        throw new Error('adapter failed mid-batch');
      }),
    ).toThrow('adapter failed mid-batch');
    expect(store.sync.getCursor(a)).toBe('cursor-1');
    expect(store.messages.idByKey(a, 'b2')).toBeNull();
    expect(store.messages.idByKey(a, 'b1')).not.toBeNull();
  });

  it('sync state maps onto the contracts', () => {
    const { store, clock } = openTestStore();
    const a = labelsAccount(store);
    store.messages.upsert(a, msg({ receivedAt: Date.UTC(2025, 5, 1) }));
    store.sync.update(a, {
      phase: 'incremental',
      lastSuccessAt: clock.now(),
      tls: {
        protocol: 'TLSv1.3',
        cipher: 'TLS_AES_256_GCM_SHA384',
        keyExchangeGroup: 'X25519MLKEM768',
        postQuantum: true,
      },
      coverageComplete: true,
    });
    const st = store.sync.getState(a);
    expect(st).toMatchObject({
      phase: 'incremental',
      lastSuccessAt: new Date(clock.now()).toISOString(),
      pendingMutations: 0,
      coverage: { complete: true, messageCount: 1, oldestSyncedAt: '2025-06-01T00:00:00.000Z' },
    });
    expect(st.tls?.postQuantum).toBe(true);
    const account = store.accounts.toAccount(a);
    expect(account?.sync.phase).toBe('incremental');
  });
});

describe('mailbox reset (UIDVALIDITY) and re-keying', () => {
  it('drops locations but preserves drafts, pins, snoozes and pending mutations', () => {
    const { store, clock } = openTestStore();
    const f = foldersAccount(store);
    const ident = store.accounts.setIdentities(f, [
      {
        key: 'me',
        name: 'Me',
        address: 'me@example.org',
        isDefault: true,
        providerConfirmed: true,
      },
    ])[0];
    const kept = store.messages.upsert(
      f,
      msg({ key: 'INBOX:1:10', h: { messageId: '<keep@example.org>' } }),
    );
    const plain = store.messages.upsert(
      f,
      msg({ key: 'INBOX:1:11', h: { messageId: '<plain@example.org>' } }),
    );
    const archived = store.messages.upsert(
      f,
      msg({ key: 'Archive:5:1', mailboxKeys: ['Archive'] }),
    );
    const conv = kept.conversationId;
    store.conversations.setPinned(conv, true);
    store.snoozes.snooze(conv, clock.now() + 3600_000, 'UTC');
    const draft = store.drafts.create({
      accountId: f,
      kind: 'reply',
      identityId: ident?.id as IdentityId,
      inReplyToMessageId: kept.messageId,
      inReplyToRfcId: '<keep@example.org>',
    });
    const mutation = store.mutations.enqueue({
      operationId: 'op-reset' as OperationId,
      accountId: f,
      type: 'archive',
      payload: { keys: ['INBOX:1:10'] },
      conversationIds: [conv],
    });

    const removed = store.mailboxes.dropAllLocations(f, 'INBOX');
    expect(removed).toBe(2);
    expect(store.messages.idByKey(f, 'INBOX:1:10')).toBeNull();
    expect(store.messages.idByKey(f, 'Archive:5:1')).toBe(archived.messageId);
    // The plain conversation had no app-local data and is gone.
    expect(store.conversations.get(plain.conversationId)).toBeNull();
    // App-local data is intact.
    expect(store.drafts.get(draft.id)?.conversationId).toBe(conv);
    expect(store.drafts.threading(draft.id)?.inReplyToRfcId).toBe('<keep@example.org>');
    expect(store.snoozes.active(conv)).not.toBeNull();
    expect(store.mutations.get(mutation.id)?.conversationIds).toEqual([conv]);
    const inbox = store.mailboxes.get(store.mailboxes.idByKey(f, 'INBOX') as never);
    expect(inbox).toMatchObject({ totalCount: 0, unreadCount: 0 });

    // The adapter re-reports the message under its new UIDVALIDITY: it rejoins the conversation.
    const again = store.messages.upsert(
      f,
      msg({ key: 'INBOX:2:10', h: { messageId: '<keep@example.org>' } }),
    );
    expect(again.conversationId).toBe(conv);
    expect(store.conversations.get(conv)).toMatchObject({ pinned: true, messageCount: 1 });
  });

  it('a labels reset drops memberships without deleting messages', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    const m = store.messages.upsert(a, msg({ mailboxKeys: ['INBOX', 'Label_work'] }));
    store.mailboxes.dropAllLocations(a, 'INBOX');
    expect(store.messages.get(m.messageId)?.mailboxIds).toHaveLength(1);
    expect(store.conversations.list({ view: 'done' }).items.map((i) => i.id)).toEqual([
      m.conversationId,
    ]);
  });

  it('re-keying keeps the row, body, attachments and app-local links', () => {
    const { store } = openTestStore();
    const f = foldersAccount(store);
    const ident = store.accounts.setIdentities(f, [
      {
        key: 'me',
        name: 'Me',
        address: 'me@example.org',
        isDefault: true,
        providerConfirmed: true,
      },
    ])[0];
    const m = store.messages.upsert(f, msg({ key: 'INBOX:1:7' }));
    store.messages.putBody(m.messageId, { text: 'body text', html: null, rawHeaders: 'X: y' });
    store.messages.setAttachments(m.messageId, [
      {
        filename: 'a.pdf',
        mimeType: 'application/pdf',
        sizeBytes: 10,
        inline: false,
        contentId: null,
        partRef: '2',
      },
    ]);
    const draft = store.drafts.create({
      accountId: f,
      kind: 'reply',
      identityId: ident?.id as IdentityId,
      inReplyToMessageId: m.messageId,
    });
    // The adapter already synced the destination copy before the move outcome arrived.
    store.messages.upsert(f, msg({ key: 'Archive:3:99', mailboxKeys: ['Archive'] }));
    const id = store.messages.rekey(f, 'INBOX:1:7', 'Archive:3:99', { mailboxKeys: ['Archive'] });
    expect(id).toBe(m.messageId);
    expect(store.messages.idByKey(f, 'Archive:3:99')).toBe(m.messageId);
    expect(store.messages.idByKey(f, 'INBOX:1:7')).toBeNull();
    expect(store.messages.getBody(m.messageId)?.text).toBe('body text');
    expect(store.messages.get(m.messageId)?.attachments).toHaveLength(1);
    expect(store.drafts.get(draft.id)?.inReplyToMessageId).toBe(m.messageId);
    expect(store.conversations.list({ view: 'done' }).items.map((i) => i.id)).toContain(
      m.conversationId,
    );
  });

  it('removing a folder removes its copies; removing a label only memberships', () => {
    const { store } = openTestStore();
    const f = foldersAccount(store);
    store.messages.upsert(f, msg({ key: 'P:1', mailboxKeys: ['Projects'] }));
    expect(store.mailboxes.remove(f, 'Projects')).toBe(true);
    expect(store.messages.idByKey(f, 'P:1')).toBeNull();
    const a = labelsAccount(store);
    const m = store.messages.upsert(a, msg({ mailboxKeys: ['Label_work', 'INBOX'] }));
    store.mailboxes.remove(a, 'Label_work');
    expect(store.messages.get(m.messageId)?.mailboxIds).toHaveLength(1);
  });

  it('reports unknown mailbox keys instead of failing', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    const r = store.messages.upsert(a, msg({ mailboxKeys: ['INBOX', 'CATEGORY_UPDATES'] }));
    expect(r.unknownMailboxKeys).toEqual(['CATEGORY_UPDATES']);
  });
});
