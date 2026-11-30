import type { ConversationPage, ConversationSummary } from '@offtray/contracts';
import { QueryClient } from '@tanstack/react-query';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { type ListData, qk } from '../src/api/queries';
import { setTransport } from '../src/api/transport';
import { leavesList, runTriage } from '../src/features/triage/triage';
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
