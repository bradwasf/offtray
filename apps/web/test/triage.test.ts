import type { ConversationPage, ConversationSummary } from '@offtray/contracts';
import { QueryClient } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { type ListData, qk } from '../src/api/queries';
import { setTransport } from '../src/api/transport';
import {
  activeFilterText,
  canDoneAll,
  collectList,
  conversationCount,
  listSpecFor,
} from '../src/features/triage/doneAll';
import { ACTION_BATCH, leavesList, runTriage } from '../src/features/triage/triage';
import { toastStore } from '../src/state/toasts';
import { apiError, bodyOf, json, recordingTransport } from './fakeFetch';

function conv(id: string, patch: Partial<ConversationSummary> = {}): ConversationSummary {
  return {
    id: id as ConversationSummary['id'],
    accountId: 'acc_1' as ConversationSummary['accountId'],
    subject: `Subject ${id}`,
    snippet: '',
    participants: [{ name: 'A', address: 'a@example.com' }],
    lastMessageAt: '2026-01-01T00:00:00.000Z',
    messageCount: 1,
    unreadCount: 1,
    draftCount: 0,
    hasAttachments: false,
    starred: false,
    pinned: false,
    priority: 'normal',
    snoozedUntil: null,
    folderId: null,
    roles: ['inbox'],
    mailboxIds: [],
    pending: false,
    failed: false,
    ...patch,
  };
}

const pages = (items: ConversationSummary[]): ListData => ({
  pages: [{ items, nextCursor: null } satisfies ConversationPage],
  pageParams: [null],
});

const inboxKey = qk.list({ view: 'inbox' });
const allKey = qk.list({ view: 'all' });
const ids = (qc: QueryClient, key: readonly unknown[]) =>
  qc.getQueryData<ListData>(key)?.pages.flatMap((p) => p.items.map((c) => c.id));

let qc: QueryClient;
beforeEach(() => {
  qc = new QueryClient({ defaultOptions: { queries: { retry: false, staleTime: Infinity } } });
  qc.setQueryData(inboxKey, pages([conv('c1'), conv('c2'), conv('c3')]));
  qc.setQueryData(allKey, pages([conv('c1'), conv('c2'), conv('c3')]));
  toastStore.set([]);
});
afterEach(() => qc.clear());

const applied = (operationId: string, affected: string[]) => ({
  operationId,
  status: 'applied',
  affectedConversationIds: affected,
  undoable: true,
  failures: [],
});

describe('optimistic triage', () => {
  it('removes a Done conversation from the inbox, keeps it in All Mail, and sends an operationId', async () => {
    let resolve!: (r: Response) => void;
    const { transport, calls } = recordingTransport(
      (_url, init) =>
        new Promise((r) => {
          resolve = r;
          void init;
        }),
    );
    setTransport(transport);
    const pending = runTriage(qc, { type: 'done', ids: ['c2' as never] });
    await new Promise((r) => setTimeout(r, 0));
    // Optimistic: before the server answers.
    expect(ids(qc, inboxKey)).toEqual(['c1', 'c3']);
    expect(ids(qc, allKey)).toEqual(['c1', 'c2', 'c3']);
    const body = bodyOf<{ operationId: string; type: string; conversationIds: string[] }>(
      calls[0]?.init,
    );
    expect(body.type).toBe('done');
    expect(body.conversationIds).toEqual(['c2']);
    expect(body.operationId).toMatch(/^op_[A-Za-z0-9_-]+$/);
    resolve(json(200, applied(body.operationId, ['c2'])));
    await pending;
    expect(toastStore.get().at(-1)?.message).toBe('Marked done');
    expect(toastStore.get().at(-1)?.action?.label).toBe('Undo');
  });

  it('rolls back when the request fails', async () => {
    setTransport(recordingTransport(() => apiError(503, 'unavailable', 'Down.')).transport);
    await runTriage(qc, { type: 'done', ids: ['c1'] as never });
    expect(ids(qc, inboxKey)).toEqual(['c1', 'c2', 'c3']);
    expect(toastStore.get().at(-1)?.tone).toBe('danger');
  });

  it('rolls back when the server reports the action failed', async () => {
    setTransport(
      recordingTransport((_u, init) => {
        const { operationId } = bodyOf<{ operationId: string }>(init);
        return json(200, {
          operationId,
          status: 'failed',
          affectedConversationIds: [],
          undoable: false,
          failures: [{ id: 'c1', category: 'transient', message: 'Provider timeout' }],
        });
      }).transport,
    );
    await runTriage(qc, { type: 'trash', ids: ['c1'] as never });
    expect(ids(qc, inboxKey)).toEqual(['c1', 'c2', 'c3']);
    expect(toastStore.get().at(-1)?.message).toContain('Provider timeout');
  });

  it('updates fields in place for toggles and does not toast', async () => {
    setTransport(
      recordingTransport((_u, init) =>
        json(200, applied(bodyOf<{ operationId: string }>(init).operationId, ['c1'])),
      ).transport,
    );
    await runTriage(qc, { type: 'star', ids: ['c1'] as never });
    expect(qc.getQueryData<ListData>(inboxKey)?.pages[0]?.items[0]?.starred).toBe(true);
    expect(toastStore.get()).toHaveLength(0);
  });

  it('undo restores the rows and calls undoAction with the same operationId', async () => {
    const { transport, calls } = recordingTransport((url, init) => {
      if (url.endsWith('/undo')) return json(200, applied(url.split('/').at(-2) ?? '', ['c3']));
      return json(200, applied(bodyOf<{ operationId: string }>(init).operationId, ['c3']));
    });
    setTransport(transport);
    await runTriage(qc, { type: 'done', ids: ['c3'] as never });
    expect(ids(qc, inboxKey)).toEqual(['c1', 'c2']);
    await toastStore.get().at(-1)?.action?.run();
    expect(ids(qc, inboxKey)).toEqual(['c1', 'c2', 'c3']);
    const opId = bodyOf<{ operationId: string }>(calls[0]?.init).operationId;
    expect(calls[1]?.url).toBe(`/api/v1/actions/${opId}/undo`);
    expect(calls[1]?.init.method).toBe('POST');
  });

  it('knows which lists an action leaves', () => {
    expect(leavesList('done', { kind: 'view', view: 'inbox' })).toBe(true);
    expect(leavesList('done', { kind: 'view', view: 'all' })).toBe(false);
    expect(leavesList('trash', { kind: 'view', view: 'trash' })).toBe(false);
    expect(leavesList('restore', { kind: 'view', view: 'done' })).toBe(true);
    expect(leavesList('snooze', { kind: 'view', view: 'snoozed' })).toBe(false);
    expect(leavesList('star', { kind: 'view', view: 'inbox' })).toBe(false);
    expect(leavesList('done', { kind: 'search' })).toBe(false);
  });
});

describe('actions larger than one request', () => {
  const many = (n: number) => Array.from({ length: n }, (_, i) => `c${i + 1}`);
  type Sent = { operationId: string; conversationIds: string[] };

  beforeEach(() => {
    qc.setQueryData(inboxKey, pages(many(1200).map((id) => conv(id))));
  });

  it('go out in batches with their own operation ids and share one Undo', async () => {
    const { transport, calls } = recordingTransport((url, init) => {
      if (url.endsWith('/undo')) return json(200, applied(url.split('/').at(-2) ?? '', []));
      const b = bodyOf<Sent>(init);
      return json(200, applied(b.operationId, b.conversationIds));
    });
    setTransport(transport);
    const outcome = await runTriage(qc, { type: 'done', ids: many(1200) as never });
    const sent = calls.map((c) => bodyOf<Sent>(c.init));
    expect(sent.map((b) => b.conversationIds.length)).toEqual([ACTION_BATCH, ACTION_BATCH, 200]);
    expect(new Set(sent.map((b) => b.operationId)).size).toBe(3);
    expect(sent.flatMap((b) => b.conversationIds)).toEqual(many(1200));
    expect(outcome).toMatchObject({ total: 1200, failed: 0 });
    expect(ids(qc, inboxKey)).toEqual([]);
    expect(toastStore.get()).toHaveLength(1);
    expect(toastStore.get()[0]?.message).toBe('Marked done · 1200 conversations');

    await toastStore.get()[0]?.action?.run();
    // Undone newest first, every batch exactly once.
    expect(calls.slice(3).map((c) => c.url)).toEqual(
      [...sent].reverse().map((b) => `/api/v1/actions/${b.operationId}/undo`),
    );
    expect(ids(qc, inboxKey)).toHaveLength(1200);
  });

  it('stop at the first failed batch, say how many were left, and can undo the rest', async () => {
    let n = 0;
    const { transport, calls } = recordingTransport((url, init) => {
      if (url.endsWith('/undo')) return json(200, applied(url.split('/').at(-2) ?? '', []));
      n += 1;
      if (n === 2) return apiError(503, 'unavailable', 'Down.');
      const b = bodyOf<Sent>(init);
      return json(200, applied(b.operationId, b.conversationIds));
    });
    setTransport(transport);
    const outcome = await runTriage(qc, { type: 'done', ids: many(1200) as never });
    // The third batch is never sent.
    expect(calls).toHaveLength(2);
    expect(outcome).toMatchObject({ total: 1200, failed: 700 });
    const toast = toastStore.get().at(-1);
    expect(toast?.tone).toBe('danger');
    expect(toast?.message).toContain('700 of 1200');
    await toast?.action?.run();
    expect(calls[2]?.url).toBe(`/api/v1/actions/${bodyOf<Sent>(calls[0]?.init).operationId}/undo`);
  });

  it('wait and repeat the same operation when the server asks to slow down', async () => {
    vi.useFakeTimers();
    try {
      let n = 0;
      const { transport, calls } = recordingTransport((_url, init) => {
        n += 1;
        if (n === 1)
          return json(429, {
            error: {
              code: 'rate_limited',
              message: 'Slow down.',
              requestId: 'req_1',
              retryAfterSeconds: 3,
            },
          });
        const b = bodyOf<Sent>(init);
        return json(200, applied(b.operationId, b.conversationIds));
      });
      setTransport(transport);
      const pending = runTriage(qc, { type: 'done', ids: ['c1'] as never });
      await vi.advanceTimersByTimeAsync(2900);
      expect(calls).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(200);
      await pending;
      expect(calls).toHaveLength(2);
      expect(bodyOf<Sent>(calls[1]?.init).operationId).toBe(
        bodyOf<Sent>(calls[0]?.init).operationId,
      );
      expect(toastStore.get().at(-1)?.message).toBe('Marked done');
    } finally {
      vi.useRealTimers();
    }
  });
});

describe('mark all done', () => {
  const page = (items: string[], nextCursor: string | null) =>
    json(200, { items: items.map((id) => conv(id)), nextCursor });

  it('reads the whole list page by page, with the filters of the list', async () => {
    const { transport, calls } = recordingTransport((url) => {
      const cursor = new URL(url, 'http://x.test').searchParams.get('cursor');
      if (cursor === null) return page(['c1', 'c2'], 'p2');
      if (cursor === 'p2') return page(['c3', 'c4'], 'p3');
      return page(['c5'], null);
    });
    setTransport(transport);
    const all = await collectList({ view: 'inbox', unread: true });
    expect(all.map((c) => c.id)).toEqual(['c1', 'c2', 'c3', 'c4', 'c5']);
    expect(calls).toHaveLength(3);
    const first = new URL(calls[0]?.url ?? '', 'http://x.test').searchParams;
    expect(first.get('view')).toBe('inbox');
    expect(first.get('unread')).toBe('true');
    expect(first.get('limit')).toBe('200');
    expect(first.has('starred')).toBe(false);
  });

  it('stops when a cursor does not advance instead of looping', async () => {
    const { transport, calls } = recordingTransport(() => page(['c1', 'c2'], 'same'));
    setTransport(transport);
    const all = await collectList({ view: 'inbox' });
    expect(all.map((c) => c.id)).toEqual(['c1', 'c2']);
    expect(calls).toHaveLength(2);
  });

  it('is offered only where Done takes mail out of the list', () => {
    const inbox = { id: 'mb_in', role: 'inbox' } as never;
    const archive = { id: 'mb_ar', role: 'archive' } as never;
    const at = (mailboxId: string) => ({ kind: 'mailbox', mailboxId, accountId: 'acc_1' }) as never;
    expect(canDoneAll({ kind: 'view', view: 'inbox' }, [])).toBe(true);
    expect(canDoneAll({ kind: 'view', view: 'unread' }, [])).toBe(true);
    expect(canDoneAll({ kind: 'view', view: 'priority' }, [])).toBe(true);
    expect(canDoneAll({ kind: 'view', view: 'done' }, [])).toBe(false);
    expect(canDoneAll({ kind: 'view', view: 'trash' }, [])).toBe(false);
    expect(canDoneAll({ kind: 'view', view: 'all' }, [])).toBe(false);
    expect(canDoneAll({ kind: 'search', q: 'x' }, [])).toBe(false);
    expect(canDoneAll(at('mb_in'), [inbox, archive])).toBe(true);
    expect(canDoneAll(at('mb_ar'), [inbox, archive])).toBe(false);
    expect(canDoneAll(at('mb_unknown'), [inbox, archive])).toBe(false);
  });

  it('describes the list and its filters', () => {
    const none = { unread: false, starred: false, hasAttachment: false };
    expect(listSpecFor({ kind: 'view', view: 'inbox' }, none)).toEqual({
      view: 'inbox',
      accountId: undefined,
    });
    expect(listSpecFor({ kind: 'search', q: 'x' }, none)).toBeNull();
    expect(activeFilterText(none)).toBe('');
    expect(activeFilterText({ unread: true, starred: false, hasAttachment: true })).toBe(
      'unread, with attachments',
    );
    expect(conversationCount(1)).toBe('1 conversation');
    expect(conversationCount(12345)).toBe('12,345 conversations');
  });
});
