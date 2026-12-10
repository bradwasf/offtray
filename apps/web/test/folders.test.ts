import type {
  ConversationPage,
  ConversationSummary,
  FolderId,
  OperationId,
} from '@offtray/contracts';
import { QueryClient } from '@tanstack/react-query';
import { afterEach, describe, expect, it } from 'vitest';
import { applyServerEvent, type ListData, qk } from '../src/api/queries';
import { setTransport } from '../src/api/transport';
import { FakeDb, FieldError, HttpError } from '../src/dev/fakeDb';
import { domainOf, folderErrorText, ruleText } from '../src/features/folders/api';
import { listSpecFor } from '../src/features/triage/doneAll';
import { applyFields, leavesList, runTriage } from '../src/features/triage/triage';
import { toastStore } from '../src/state/toasts';
import { ApiRequestError } from '../src/api/client';
import { bodyOf, json, recordingTransport } from './fakeFetch';

const NOW = Date.parse('2026-12-10T09:00:00.000Z');
const db = () => new FakeDb(() => NOW, 'default', {});
const op = (s: string) => `op_${s}` as OperationId;
const travel = 'fld_travel' as FolderId;
const receipts = 'fld_receipts' as FolderId;
const listIds = (d: FakeDb, q: Parameters<FakeDb['list']>[0]) => d.list(q).items.map((c) => c.id);
const byId = (d: FakeDb, subject: RegExp) => {
  const c = d.convs.find((x) => subject.test(x.subject));
  if (!c) throw new Error(`no seeded conversation ${subject}`);
  return c;
};

describe('fake server: app-only folders (ADR 0025)', () => {
  it('seeds two synthetic folders with rules, membership and topics', () => {
    const d = db();
    const folders = d.folderList();
    expect(folders.map((f) => [f.name, f.skipInbox, f.position])).toEqual([
      ['Travel', false, 0],
      ['Receipts', true, 1],
    ]);
    expect(folders.every((f) => f.rules.length === 1)).toBe(true);
    const order = byId(d, /order has shipped/);
    expect(d.summary(order).folderId).toBe(receipts);
    const topics = new Set(d.convs.flatMap((c) => d.messages(c).map((m) => m.topic)));
    expect(topics).toEqual(new Set([null, 'newsletter', 'notification', 'mailing_list']));
  });

  it('keeps a skipInbox folder out of Inbox, Unread, Priority and their counts', () => {
    const d = db();
    const order = byId(d, /order has shipped/);
    order.unread = true;
    expect(listIds(d, { view: 'inbox', limit: 500 })).not.toContain(order.id);
    expect(listIds(d, { view: 'unread', limit: 500 })).not.toContain(order.id);
    expect(listIds(d, { folderId: receipts, limit: 50 })).toEqual([order.id]);
    const counts = d.counts();
    expect(counts.folders[receipts]).toBe(1);
    expect(counts.unified.inbox).toBe(
      d.list({ view: 'inbox', unread: true, limit: 500 }).items.length,
    );
    // Turning skipInbox off brings it back to the Inbox; the folder still lists it.
    d.updateFolder(receipts, { skipInbox: false });
    expect(listIds(d, { view: 'inbox', limit: 500 })).toContain(order.id);
    expect(listIds(d, { folderId: receipts, limit: 50 })).toEqual([order.id]);
  });

  it('a folder without skipInbox leaves the Inbox alone', () => {
    const d = db();
    const boarding = byId(d, /Boarding pass/);
    expect(d.summary(boarding).folderId).toBe(travel);
    expect(listIds(d, { view: 'inbox', limit: 500 })).toContain(boarding.id);
  });

  it('set_folder files and unfiles, records an opt-out, and undoes', () => {
    const d = db();
    const c = byId(d, /Interview loop/);
    d.perform({
      operationId: op('a'),
      type: 'set_folder',
      conversationIds: [c.id],
      messageIds: [],
      folderId: receipts,
    });
    expect(listIds(d, { view: 'inbox', limit: 500 })).not.toContain(c.id);
    expect(listIds(d, { folderId: receipts, limit: 50 })).toContain(c.id);
    d.undoOp(op('a'));
    expect(d.summary(d.conv(c.id)).folderId).toBeNull();
    expect(listIds(d, { view: 'inbox', limit: 500 })).toContain(c.id);

    // Taking a routed conversation out by hand stops rules from filing it again.
    const order = byId(d, /order has shipped/);
    d.perform({
      operationId: op('b'),
      type: 'set_folder',
      conversationIds: [order.id],
      messageIds: [],
      folderId: null,
    });
    expect(order.folderOptOut).toBe(true);
    d.routeNewMail(order);
    expect(order.folderId).toBeNull();
  });

  it('refuses set_folder into a folder that does not exist', () => {
    const d = db();
    expect(() =>
      d.perform({
        operationId: op('c'),
        type: 'set_folder',
        conversationIds: [byId(d, /Interview loop/).id],
        messageIds: [],
        folderId: 'fld_missing' as FolderId,
      }),
    ).toThrow(HttpError);
  });

  it('validates names case-insensitively and renumbers positions', () => {
    const d = db();
    expect(() => d.createFolder({ name: 'travel', colorIndex: 0, skipInbox: false })).toThrow(
      /already exists/,
    );
    const work = d.createFolder({ name: 'Work', colorIndex: 1, skipInbox: true });
    expect(work.position).toBe(2);
    d.updateFolder(work.id, { position: 0 });
    expect(d.folderList().map((f) => f.name)).toEqual(['Work', 'Travel', 'Receipts']);
    expect(d.folderList().map((f) => f.position)).toEqual([0, 1, 2]);
  });

  it('normalizes rule values and rejects malformed ones on `value`', () => {
    const d = db();
    const r = d.createFolderRule(travel, {
      kind: 'sender',
      value: '  Maya.Chen@Work.Example.org ',
      accountId: null,
      applyToExisting: false,
    });
    expect(r.rule.value).toBe('maya.chen@work.example.org');
    for (const [kind, value] of [
      ['sender', 'not an address'],
      ['domain', '@example.com'],
      ['domain', 'nodot'],
      ['topic', 'spam'],
    ] as const) {
      let err: unknown;
      try {
        d.createFolderRule(travel, { kind, value, accountId: null, applyToExisting: false });
      } catch (e) {
        err = e;
      }
      expect(err).toBeInstanceOf(FieldError);
      expect((err as FieldError).path).toBe('value');
    }
    // One sender routes to one folder.
    expect(() =>
      d.createFolderRule(receipts, {
        kind: 'sender',
        value: 'maya.chen@work.example.org',
        accountId: null,
        applyToExisting: false,
      }),
    ).toThrow(/already sends mail to “Travel”/);
  });

  it('applyToExisting files matching inbox conversations in no folder', () => {
    const d = db();
    const maya = d.convs.filter(
      (c) =>
        c.location === 'inbox' &&
        c.accountId === 'acc_work' &&
        !c.folderId &&
        c.messages.at(-1)?.from.address === 'maya.chen@work.example.org',
    );
    expect(maya.length).toBeGreaterThan(0);
    const res = d.createFolderRule(travel, {
      kind: 'domain',
      value: 'work.example.org',
      accountId: 'acc_work' as never,
      applyToExisting: true,
    });
    expect(res.filedConversations).toBeGreaterThanOrEqual(maya.length);
    for (const c of maya) expect(c.folderId).toBe(travel);
  });

  it('routes by specificity: sender, then the longest domain, then topic', () => {
    const d = db();
    const c = byId(d, /Issue 142/); // a newsletter from issue@fieldnotes.example.com
    c.folderId = null;
    const news = d.createFolder({ name: 'News', colorIndex: 0, skipInbox: true });
    const shallow = d.createFolder({ name: 'Shallow', colorIndex: 0, skipInbox: false });
    const deep = d.createFolder({ name: 'Deep', colorIndex: 0, skipInbox: false });
    const person = d.createFolder({ name: 'Person', colorIndex: 0, skipInbox: false });
    const add = (folderId: string, kind: 'sender' | 'domain' | 'topic', value: string) =>
      d.createFolderRule(folderId, { kind, value, accountId: null, applyToExisting: false });
    add(news.id, 'topic', 'newsletter');
    expect(d.routeFor(c)).toBe(news.id);
    add(shallow.id, 'domain', 'example.com');
    expect(d.routeFor(c)).toBe(shallow.id);
    add(deep.id, 'domain', 'fieldnotes.example.com');
    expect(d.routeFor(c)).toBe(deep.id);
    add(person.id, 'sender', 'issue@fieldnotes.example.com');
    expect(d.routeFor(c)).toBe(person.id);
  });

  it('deleting a folder returns its conversations and removes its rules', () => {
    const d = db();
    const order = byId(d, /order has shipped/);
    d.deleteFolder(receipts);
    expect(d.folderList().map((f) => f.name)).toEqual(['Travel']);
    expect(d.folderRules.some((r) => r.folderId === receipts)).toBe(false);
    expect(order.folderId).toBeNull();
    expect(listIds(d, { view: 'inbox', limit: 500 })).toContain(order.id);
    expect(Object.keys(d.counts().folders)).toEqual([travel]);
  });
});

/* ------------------------------------------------------------- client side */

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

afterEach(() => toastStore.set([]));

describe('set_folder on the client', () => {
  it('leaves Inbox-cut views only for a folder that skips the Inbox', () => {
    const hide = { id: receipts, skipInbox: true };
    const keep = { id: travel, skipInbox: false };
    expect(leavesList('set_folder', { kind: 'view', view: 'inbox' }, undefined, hide)).toBe(true);
    expect(leavesList('set_folder', { kind: 'view', view: 'unread' }, undefined, hide)).toBe(true);
    expect(leavesList('set_folder', { kind: 'view', view: 'inbox' }, undefined, keep)).toBe(false);
    expect(leavesList('set_folder', { kind: 'view', view: 'all' }, undefined, hide)).toBe(false);
    expect(leavesList('set_folder', { kind: 'folder', id: travel }, undefined, hide)).toBe(true);
    expect(
      leavesList('set_folder', { kind: 'folder', id: travel }, undefined, { ...keep, id: null }),
    ).toBe(true);
    expect(leavesList('set_folder', { kind: 'folder', id: travel }, undefined, keep)).toBe(false);
    // Done conversations stay in their folder; snoozed ones leave it.
    expect(leavesList('done', { kind: 'folder', id: travel })).toBe(false);
    expect(leavesList('snooze', { kind: 'folder', id: travel })).toBe(true);
    expect(
      applyFields(conv('c1'), { type: 'set_folder', ids: [], folderId: travel }).folderId,
    ).toBe(travel);
  });

  it('selects a folder list by folderId', () => {
    expect(
      listSpecFor(
        { kind: 'folder', folderId: travel },
        { unread: true, starred: false, hasAttachment: false },
      ),
    ).toEqual({ folderId: travel, unread: true, starred: undefined, hasAttachment: undefined });
  });

  it('files optimistically, sends folderId (or null), and offers Undo', async () => {
    const { transport, calls } = recordingTransport((url) => {
      if (url.endsWith('/actions'))
        return json(200, {
          operationId: 'op_x',
          status: 'applied',
          affectedConversationIds: ['c1'],
          undoable: true,
          failures: [],
        });
      return json(200, {});
    });
    setTransport(transport);
    const qc = new QueryClient();
    const inbox = qk.list({ view: 'inbox' });
    const folderKey = qk.list({ folderId: receipts });
    qc.setQueryData(inbox, pages([conv('c1'), conv('c2')]));
    qc.setQueryData(folderKey, pages([conv('c3', { folderId: receipts })]));

    const run = runTriage(qc, {
      type: 'set_folder',
      ids: ['c1' as never],
      folderId: receipts,
      skipInbox: true,
      message: 'Moved to Receipts',
    });
    await new Promise((r) => setTimeout(r, 0));
    expect(qc.getQueryData<ListData>(inbox)?.pages[0]?.items.map((c) => c.id)).toEqual(['c2']);
    await run;
    expect(bodyOf<{ folderId: string; type: string }>(calls[0]?.init)).toMatchObject({
      type: 'set_folder',
      folderId: receipts,
    });
    const toast = toastStore.get().at(-1);
    expect(toast?.message).toBe('Moved to Receipts');
    expect(toast?.action?.label).toBe('Undo');

    await runTriage(qc, { type: 'set_folder', ids: ['c3' as never], folderId: null });
    const unfile = calls.filter((c) => c.url.endsWith('/actions')).at(-1);
    expect(bodyOf<{ folderId: unknown }>(unfile?.init).folderId).toBeNull();
  });

  it('a `folders` change refetches folders, lists and counts', () => {
    const qc = new QueryClient();
    qc.setQueryData(qk.folders, []);
    qc.setQueryData(qk.counts, {});
    qc.setQueryData(qk.list({ view: 'inbox' }), pages([]));
    applyServerEvent(qc, {
      type: 'changed',
      scope: 'folders',
      accountId: null,
      conversationIds: null,
    });
    expect(qc.getQueryState(qk.folders)?.isInvalidated).toBe(true);
    expect(qc.getQueryState(qk.counts)?.isInvalidated).toBe(true);
    expect(qc.getQueryState(qk.list({ view: 'inbox' }))?.isInvalidated).toBe(true);
  });
});

describe('folder wording', () => {
  it('describes rules and errors plainly', () => {
    expect(ruleText({ kind: 'sender', value: 'a@example.com' })).toBe('From a@example.com');
    expect(ruleText({ kind: 'domain', value: 'example.org' })).toBe('From anyone at example.org');
    expect(ruleText({ kind: 'topic', value: 'mailing_list' })).toBe('All mailing lists');
    expect(domainOf('Someone@Sub.Example.COM')).toBe('sub.example.com');
    const invalid = new ApiRequestError({
      status: 400,
      code: 'validation_failed',
      message: 'The request is invalid.',
      details: [{ path: 'value', message: 'Enter a domain.' }],
    });
    expect(folderErrorText(invalid, 'value')).toBe('Enter a domain.');
    const conflict = new ApiRequestError({
      status: 409,
      code: 'conflict',
      message: 'A folder with that name already exists.',
    });
    expect(folderErrorText(conflict)).toBe('A folder with that name already exists.');
  });
});
