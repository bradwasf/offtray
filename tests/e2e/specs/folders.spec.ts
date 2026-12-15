/**
 * App-only folders and routing rules (ADR 0025) through the real engine:
 * every folder route's response is validated against the contract by
 * `support/api.ts`, and the UI's folder actions are re-read through the API
 * after a reload.
 */
import type { Page } from '@playwright/test';
import { ApiError, type Api } from '../support/api';
import { detail, listAll } from '../support/data';
import { conversationList, expect, test } from '../support/fixtures';
import { apiListIds, openConversation, rowById } from '../support/ui';

const folderNav = (page: Page) =>
  page.getByRole('navigation', { name: 'Mailboxes' }).getByRole('list', { name: 'Folders' });
const toasts = (page: Page) => page.getByRole('region', { name: 'Notifications' });

async function inList(api: Api, query: Record<string, string>, id: string): Promise<boolean> {
  return (await apiListIds(api, query)).includes(id);
}

async function errorCode(p: Promise<unknown>): Promise<string | undefined> {
  try {
    await p;
  } catch (e) {
    if (e instanceof ApiError) return e.code;
    throw e;
  }
  return 'ok';
}

test.describe('app-only folders through the real engine', () => {
  test('folder routes, set_folder with undo, skipInbox views and counts', async ({ owner }) => {
    const api = owner.api;
    const folder = await api.call('createFolder', {
      body: { name: '  Clients  ', skipInbox: true },
    });
    expect(folder.name).toBe('Clients');
    expect(folder.position).toBe(0);
    expect(
      await errorCode(api.call('createFolder', { body: { name: 'clients', skipInbox: false } })),
    ).toBe('conflict');

    const [first] = await listAll(api, { view: 'inbox' });
    if (!first) throw new Error('empty inbox');
    const op = `op_folders_${Date.now()}`;
    await api.call('performAction', {
      body: {
        operationId: op,
        type: 'set_folder',
        conversationIds: [first.id],
        folderId: folder.id,
      },
    });
    expect((await detail(api, first.id)).conversation.folderId).toBe(folder.id);
    expect(await inList(api, { view: 'inbox' }, first.id)).toBe(false);
    expect(await inList(api, { folderId: folder.id }, first.id)).toBe(true);
    const counts = await api.call('getViewCounts');
    expect(Object.keys(counts.folders)).toContain(folder.id);

    await api.call('undoAction', { params: { operationId: op } });
    expect((await detail(api, first.id)).conversation.folderId).toBeNull();
    expect(await inList(api, { view: 'inbox' }, first.id)).toBe(true);

    // Turning Hide from Inbox off makes the folder an extra view only.
    await api.call('performAction', {
      body: {
        operationId: `${op}_2`,
        type: 'set_folder',
        conversationIds: [first.id],
        folderId: folder.id,
      },
    });
    const updated = await api.call('updateFolder', {
      params: { folderId: folder.id },
      body: { skipInbox: false, name: 'Client work' },
    });
    expect(updated).toMatchObject({ skipInbox: false, name: 'Client work' });
    expect(await inList(api, { view: 'inbox' }, first.id)).toBe(true);
    expect(await inList(api, { folderId: folder.id }, first.id)).toBe(true);

    const listed = await api.call('listFolders');
    expect(listed.items.map((f) => f.id)).toEqual([folder.id]);
    expect(listed.items[0]?.totalCount).toBeGreaterThan(0);

    await api.call('deleteFolder', { params: { folderId: folder.id } });
    expect((await api.call('listFolders')).items).toEqual([]);
    expect((await detail(api, first.id)).conversation.folderId).toBeNull();
    expect(await inList(api, { view: 'inbox' }, first.id)).toBe(true);
  });

  test('a sender rule files existing inbox mail; malformed values are refused', async ({
    owner,
  }) => {
    const api = owner.api;
    const folder = await api.call('createFolder', { body: { name: 'Routed', skipInbox: true } });
    const inbox = await listAll(api, { view: 'inbox' });
    const d = inbox[0] ? await detail(api, inbox[0].id) : null;
    const sender = d?.messages.find((m) => m.from)?.from?.address;
    if (!sender) throw new Error('no inbox sender');

    expect(
      await errorCode(
        api.call('createFolderRule', {
          params: { folderId: folder.id },
          body: { kind: 'domain', value: 'not a domain', accountId: null },
        }),
      ),
    ).toBe('validation_failed');
    expect(
      await errorCode(
        api.call('createFolderRule', {
          params: { folderId: folder.id },
          body: { kind: 'topic', value: 'receipts', accountId: null },
        }),
      ),
    ).toBe('validation_failed');

    const created = await api.call('createFolderRule', {
      params: { folderId: folder.id },
      body: { kind: 'sender', value: sender.toUpperCase(), accountId: null, applyToExisting: true },
    });
    expect(created.rule.value).toBe(sender.toLowerCase());
    expect(created.filedConversations).toBeGreaterThan(0);
    const filed = await apiListIds(api, { folderId: folder.id });
    expect(filed.length).toBe(created.filedConversations);
    for (const id of filed) expect(await inList(api, { view: 'inbox' }, id)).toBe(false);

    // One sender routes to one folder.
    const other = await api.call('createFolder', { body: { name: 'Other', skipInbox: false } });
    expect(
      await errorCode(
        api.call('createFolderRule', {
          params: { folderId: other.id },
          body: { kind: 'sender', value: sender, accountId: null },
        }),
      ),
    ).toBe('conflict');

    // Deleting a rule leaves filed conversations where they are.
    await api.call('deleteFolderRule', {
      params: { folderId: folder.id, ruleId: created.rule.id },
    });
    expect(await apiListIds(api, { folderId: folder.id })).toEqual(filed);
  });

  test('UI: create a folder, file a conversation, undo, persists across reload', async ({
    app,
    owner,
  }) => {
    const api = owner.api;
    await app.getByRole('button', { name: 'New folder' }).click();
    const dialog = app.getByRole('dialog', { name: 'New folder' });
    await dialog.getByLabel('Name').fill('Clients');
    await dialog.getByRole('switch', { name: 'Hide from Inbox' }).click();
    await dialog.getByRole('button', { name: 'Create folder' }).click();
    await expect(dialog).toHaveCount(0);
    await expect(folderNav(app).getByRole('button', { name: /^Clients/ })).toBeVisible();
    const folder = (await api.call('listFolders')).items.find((f) => f.name === 'Clients');
    if (!folder) throw new Error('folder not created on the server');
    expect(folder.skipInbox).toBe(true);

    const [first] = await listAll(api, { view: 'inbox' });
    if (!first) throw new Error('empty inbox');
    await openConversation(app, first.id);
    await app.keyboard.press('Shift+V');
    const picker = app.getByRole('dialog', { name: 'Move to folder' });
    await picker.getByRole('option', { name: /Clients/ }).click();
    await expect(rowById(app, first.id)).toHaveCount(0);
    await expect.poll(() => inList(api, { folderId: folder.id }, first.id)).toBe(true);
    await expect.poll(() => inList(api, { view: 'inbox' }, first.id)).toBe(false);

    await toasts(app).getByRole('button', { name: /Undo/ }).click();
    await expect(rowById(app, first.id)).toHaveCount(1);
    await expect.poll(() => inList(api, { view: 'inbox' }, first.id)).toBe(true);

    // File it again and check it survives a reload.
    await openConversation(app, first.id);
    await app.keyboard.press('Shift+V');
    await picker.getByRole('option', { name: /Clients/ }).click();
    await expect(rowById(app, first.id)).toHaveCount(0);
    // The row disappears optimistically. Reload only after the write reaches the server.
    await expect.poll(() => inList(api, { folderId: folder.id }, first.id)).toBe(true);
    await app.reload();
    await expect(conversationList(app)).toBeVisible();
    await expect(rowById(app, first.id)).toHaveCount(0);
    await folderNav(app)
      .getByRole('button', { name: /^Clients/ })
      .click();
    await expect(rowById(app, first.id)).toHaveCount(1);
    expect((await detail(api, first.id)).conversation.folderId).toBe(folder.id);
  });
});
