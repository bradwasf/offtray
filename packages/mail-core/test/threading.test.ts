import { describe, expect, it } from 'vitest';
import type { AccountId, ConversationId } from '@shm/contracts';
import {
  assignConversation,
  nativeThreadKey,
  threadKeyBelongsTo,
  type ThreadingInput,
  type ThreadLookupPort,
} from '../src';

const A = 'acct_a' as AccountId;
const B = 'acct_b' as AccountId;

/**
 * Minimal in-memory model of what the sync engine does with a decision:
 * index thread keys per account and apply joins, creates and merges.
 */
class FakeStore implements ThreadLookupPort {
  private next = 1;
  readonly index = new Map<AccountId, Map<string, ConversationId>>();
  readonly lookups: Array<{ accountId: AccountId; ids: readonly string[] }> = [];
  readonly messages = new Map<string, ConversationId>();

  findConversationsByMessageIds(accountId: AccountId, ids: readonly string[]): ConversationId[] {
    this.lookups.push({ accountId, ids });
    const idx = this.index.get(accountId) ?? new Map<string, ConversationId>();
    return [
      ...new Set(ids.map((id) => idx.get(id)).filter((c): c is ConversationId => c !== undefined)),
    ];
  }

  async add(
    name: string,
    input: Omit<ThreadingInput, 'accountId'> & { accountId?: AccountId },
  ): Promise<ConversationId> {
    const accountId = input.accountId ?? A;
    const { decision } = await assignConversation({ ...input, accountId }, this);
    let conv: ConversationId;
    if (decision.action === 'create') {
      conv = `c${String(this.next++).padStart(4, '0')}` as ConversationId;
    } else {
      conv = decision.conversationId;
    }
    const idx = this.index.get(accountId) ?? new Map<string, ConversationId>();
    this.index.set(accountId, idx);
    if (decision.action === 'merge') {
      for (const [key, value] of idx) if (decision.merge.includes(value)) idx.set(key, conv);
      for (const [key, value] of this.messages)
        if (decision.merge.includes(value)) this.messages.set(key, conv);
    }
    for (const key of decision.threadKeys) idx.set(key, conv);
    this.messages.set(name, conv);
    return conv;
  }

  conv(name: string): ConversationId {
    return this.messages.get(name)!;
  }
}

describe('assignConversation', () => {
  it('creates, then joins replies by In-Reply-To and References', async () => {
    const s = new FakeStore();
    const root = await s.add('root', {
      messageId: '<root@example.com>',
      inReplyTo: null,
      references: [],
    });
    const reply = await s.add('reply', {
      messageId: '<r1@example.com>',
      inReplyTo: '<root@example.com>',
      references: ['<root@example.com>'],
    });
    const reply2 = await s.add('reply2', {
      messageId: '<r2@example.com>',
      inReplyTo: null,
      references: ['<root@example.com> <r1@example.com>'],
    });
    expect(reply).toBe(root);
    expect(reply2).toBe(root);
  });

  it('never threads by subject alone', async () => {
    const s = new FakeStore();
    const a = await s.add('a', { messageId: '<a@example.com>', inReplyTo: null, references: [] });
    const b = await s.add('b', { messageId: '<b@example.com>', inReplyTo: null, references: [] });
    expect(a).not.toBe(b);
  });

  it('merges conversations when a late parent links them (out-of-order arrival)', async () => {
    const s = new FakeStore();
    // Child arrives first and references a parent we have not seen.
    await s.add('child', {
      messageId: '<child@example.com>',
      inReplyTo: '<parent@example.com>',
      references: ['<parent@example.com>'],
    });
    await s.add('root', { messageId: '<root@example.com>', inReplyTo: null, references: [] });
    expect(s.conv('child')).not.toBe(s.conv('root'));
    // The parent arrives and references the root: both conversations become one.
    const parent = await s.add('parent', {
      messageId: '<parent@example.com>',
      inReplyTo: '<root@example.com>',
      references: ['<root@example.com>'],
    });
    expect(s.conv('child')).toBe(parent);
    expect(s.conv('root')).toBe(parent);
  });

  it('reports a merge decision with a deterministic surviving conversation', async () => {
    const port: ThreadLookupPort = {
      findConversationsByMessageIds: () => [
        'c9' as ConversationId,
        'c2' as ConversationId,
        'c5' as ConversationId,
      ],
    };
    const r = await assignConversation(
      { accountId: A, messageId: '<x@example.com>', inReplyTo: '<p@example.com>', references: [] },
      port,
    );
    expect(r.decision).toEqual({
      action: 'merge',
      conversationId: 'c2',
      merge: ['c5', 'c9'],
      threadKeys: ['<x@example.com>', '<p@example.com>'],
    });
  });

  it('never threads across accounts', async () => {
    const s = new FakeStore();
    const a = await s.add('a', {
      messageId: '<shared@example.com>',
      inReplyTo: null,
      references: [],
    });
    const b = await s.add('b', {
      accountId: B,
      messageId: '<reply@example.com>',
      inReplyTo: '<shared@example.com>',
      references: ['<shared@example.com>'],
    });
    expect(b).not.toBe(a);
    expect(s.lookups.every((l) => l.accountId === A || l.accountId === B)).toBe(true);
    expect(s.lookups.at(-1)!.accountId).toBe(B);
  });

  it('handles absent Message-IDs: standalone, or joined through references', async () => {
    const s = new FakeStore();
    const lone1 = await s.add('lone1', { messageId: null, inReplyTo: null, references: [] });
    const lone2 = await s.add('lone2', { messageId: null, inReplyTo: null, references: [] });
    expect(lone1).not.toBe(lone2);
    const root = await s.add('root', {
      messageId: '<root@example.com>',
      inReplyTo: null,
      references: [],
    });
    const anon = await s.add('anon', {
      messageId: 'garbage-without-at',
      inReplyTo: '<root@example.com>',
      references: [],
    });
    expect(anon).toBe(root);
    const r = await assignConversation(
      { accountId: A, messageId: null, inReplyTo: null, references: [] },
      s,
    );
    expect(r.warnings).toContain('no_message_id');
    expect(r.decision).toEqual({ action: 'create', threadKeys: [] });
  });

  it('does not let a colliding Message-ID pull a message into another conversation', async () => {
    const s = new FakeStore();
    const original = await s.add('original', {
      messageId: '<dup@example.com>',
      inReplyTo: null,
      references: [],
    });
    const other = await s.add('other', {
      messageId: '<other@example.com>',
      inReplyTo: null,
      references: [],
    });
    // A different message reusing the same id, replying to `other`.
    const imposter = await s.add('imposter', {
      messageId: '<dup@example.com>',
      inReplyTo: '<other@example.com>',
      references: [],
      messageIdCollision: true,
    });
    expect(imposter).toBe(other);
    expect(s.conv('original')).toBe(original);
    expect(original).not.toBe(other);
    const r = await assignConversation(
      {
        accountId: A,
        messageId: '<dup@example.com>',
        inReplyTo: null,
        references: [],
        messageIdCollision: true,
      },
      s,
    );
    expect(r.decision).toEqual({ action: 'create', threadKeys: [] });
    expect(r.warnings).toContain('message_id_collision');
  });

  it('copies of the same message (same Message-ID, no collision flag) stay together', async () => {
    const s = new FakeStore();
    const inbox = await s.add('inbox-copy', {
      messageId: '<m@example.com>',
      inReplyTo: null,
      references: [],
    });
    const archive = await s.add('archive-copy', {
      messageId: '<m@example.com>',
      inReplyTo: null,
      references: [],
    });
    expect(archive).toBe(inbox);
  });

  it('ignores self references and reference loops', async () => {
    const s = new FakeStore();
    const r = await assignConversation(
      {
        accountId: A,
        messageId: '<self@example.com>',
        inReplyTo: '<self@example.com>',
        references: ['<self@example.com> <self@example.com>'],
      },
      s,
    );
    expect(r.decision).toEqual({ action: 'create', threadKeys: ['<self@example.com>'] });
    expect(r.warnings).toContain('self_reference');
    // a -> b and b -> a: both end up in one conversation and nothing loops.
    await s.add('a', {
      messageId: '<a@example.com>',
      inReplyTo: '<b@example.com>',
      references: ['<b@example.com>'],
    });
    await s.add('b', {
      messageId: '<b@example.com>',
      inReplyTo: '<a@example.com>',
      references: ['<a@example.com>'],
    });
    expect(s.conv('a')).toBe(s.conv('b'));
  });

  it('bounds very long References', async () => {
    const s = new FakeStore();
    const refs = Array.from({ length: 10_000 }, (_, i) => `<r${i}@example.com>`);
    const r = await assignConversation(
      { accountId: A, messageId: '<x@example.com>', inReplyTo: null, references: [refs.join(' ')] },
      s,
      { maxReferences: 20 },
    );
    expect(r.decision.threadKeys.length).toBeLessThanOrEqual(22);
    expect(r.decision.threadKeys).toContain('<r0@example.com>');
    expect(r.decision.threadKeys).toContain('<r9999@example.com>');
    expect(r.warnings).toContain('references_truncated');
    const many = await assignConversation(
      { accountId: A, messageId: '<y@example.com>', inReplyTo: null, references: refs },
      s,
      { maxReferences: 20 },
    );
    expect(many.decision.threadKeys.length).toBeLessThanOrEqual(22);
  });

  it('refuses to merge more than maxMerge conversations through a hub id', async () => {
    const hub: ThreadLookupPort = {
      findConversationsByMessageIds: (_account, ids) =>
        ids.length === 1 && ids[0] === '<parent@example.com>'
          ? ['c-parent' as ConversationId]
          : (Array.from({ length: 20 }, (_, i) => `c${i}`) as ConversationId[]),
    };
    const r = await assignConversation(
      {
        accountId: A,
        messageId: '<x@example.com>',
        inReplyTo: '<parent@example.com>',
        references: ['<common@localhost.example>'],
      },
      hub,
      { maxMerge: 4 },
    );
    expect(r.warnings).toContain('merge_limit');
    expect(r.decision).toEqual({
      action: 'join',
      conversationId: 'c-parent',
      threadKeys: ['<x@example.com>', '<parent@example.com>'],
    });
  });

  it('accepts synchronous and asynchronous ports', async () => {
    const asyncPort: ThreadLookupPort = {
      findConversationsByMessageIds: () => Promise.resolve(['c1' as ConversationId]),
    };
    const r = await assignConversation(
      { accountId: A, messageId: '<x@example.com>', inReplyTo: '<p@example.com>', references: [] },
      asyncPort,
    );
    expect(r.decision.action).toBe('join');
  });
});

describe('nativeThreadKey', () => {
  it('scopes provider thread ids to the account', () => {
    const a = nativeThreadKey(A, '18c0ffee');
    const b = nativeThreadKey(B, '18c0ffee');
    expect(a).not.toBe(b);
    expect(threadKeyBelongsTo(A, a!)).toBe(true);
    expect(threadKeyBelongsTo(B, a!)).toBe(false);
  });

  it('rejects empty, oversized and control-character keys and escapes separators', () => {
    expect(nativeThreadKey(A, '')).toBeNull();
    expect(nativeThreadKey(A, null)).toBeNull();
    expect(nativeThreadKey(A, 'x'.repeat(600))).toBeNull();
    expect(nativeThreadKey(A, 'a\nb')).toBeNull();
    expect(nativeThreadKey(A, 'x:native:y')).toBe('acct_a:native:x%3Anative%3Ay');
  });
});
