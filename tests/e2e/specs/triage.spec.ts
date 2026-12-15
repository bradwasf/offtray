import type { Locator, Page } from '@playwright/test';
import type { Api } from '../support/api';
import { accountId, detail, listAll, type Summary } from '../support/data';
import { conversationList, expect, test } from '../support/fixtures';
import { apiListIds, openConversation, openView, rowById } from '../support/ui';

const toolbar = (page: Page) => page.getByRole('toolbar', { name: 'Conversation actions' });
const toasts = (page: Page) => page.getByRole('region', { name: 'Notifications' });

/** Clicks something that performs an action and waits for the server to accept it. */
async function act(page: Page, target: Locator): Promise<void> {
  const accepted = page.waitForResponse(
    (r) =>
      /\/api\/v1\/actions(\/|$)/.test(new URL(r.url()).pathname) && r.request().method() === 'POST',
  );
  await target.click();
  expect((await accepted).status()).toBe(200);
}

/** Waits until the engine has applied every queued mutation (nothing pending). */
async function settled(api: Api, id: string): Promise<Summary> {
  let last: Summary | null = null;
  await expect
    .poll(
      async () => {
        last = (await detail(api, id)).conversation;
        return last.pending;
      },
      { timeout: 15_000 },
    )
    .toBe(false);
  if (!last) throw new Error('unreachable');
  return last;
}

async function inView(api: Api, view: string, id: string): Promise<boolean> {
  return (await apiListIds(api, { view })).includes(id);
}

/** Reload, then re-read through the API: the state really persisted on the server. */
async function reloadAndRead(page: Page, api: Api, id: string): Promise<Summary> {
  await page.reload();
  await expect(conversationList(page)).toBeVisible();
  return settled(api, id);
}

test.describe('triage through the real engine', () => {
  test('Done and undo', async ({ app, owner }) => {
    const [first] = await listAll(owner.api, { view: 'inbox' });
    if (!first) throw new Error('empty inbox');
    await openConversation(app, first.id);
    await toolbar(app).getByRole('button', { name: 'Done' }).click();
    await expect(rowById(app, first.id)).toHaveCount(0);
    await settled(owner.api, first.id);
    await expect.poll(() => inView(owner.api, 'inbox', first.id)).toBe(false);
    await expect.poll(() => inView(owner.api, 'done', first.id)).toBe(true);

    await toasts(app).getByRole('button', { name: /Undo/ }).click();
    await expect(rowById(app, first.id)).toHaveCount(1);
    await settled(owner.api, first.id);
    await expect.poll(() => inView(owner.api, 'inbox', first.id)).toBe(true);

    const after = await reloadAndRead(app, owner.api, first.id);
    expect(after.roles).toContain('inbox');
    await expect(rowById(app, first.id)).toHaveCount(1);
  });

  test('read/unread, star and pin persist', async ({ app, owner }) => {
    const unread = (await listAll(owner.api, { view: 'inbox', unread: true }))[0];
    if (!unread) throw new Error('no unread conversation');
    await openConversation(app, unread.id);
    // Opening marks read (preference markReadOnOpen).
    await expect.poll(async () => (await settled(owner.api, unread.id)).unreadCount).toBe(0);
    await toolbar(app).getByRole('button', { name: 'Mark unread' }).click();
    await expect
      .poll(async () => (await settled(owner.api, unread.id)).unreadCount)
      .toBeGreaterThan(0);

    const before = await settled(owner.api, unread.id);
    await toolbar(app)
      .getByRole('button', { name: before.starred ? 'Unstar' : 'Star' })
      .click();
    await expect
      .poll(async () => (await settled(owner.api, unread.id)).starred)
      .toBe(!before.starred);

    await toolbar(app).getByRole('button', { name: 'More actions' }).click();
    await app.getByRole('menuitem', { name: /^Pin/ }).click();
    await expect.poll(async () => (await settled(owner.api, unread.id)).pinned).toBe(true);

    const after = await reloadAndRead(app, owner.api, unread.id);
    expect(after.unreadCount).toBeGreaterThan(0);
    expect(after.starred).toBe(!before.starred);
    expect(after.pinned).toBe(true);
    await expect.poll(() => inView(owner.api, 'pinned', unread.id)).toBe(true);
    // The reloaded UI shows the same state.
    await openView(app, 'pinned');
    await expect(rowById(app, unread.id)).toHaveCount(1);
  });

  test('snooze with a preset and a custom time, Snoozed view, unsnooze', async ({ app, owner }) => {
    const [a, b] = await listAll(owner.api, { view: 'inbox' });
    if (!a || !b) throw new Error('inbox too small');
    await openConversation(app, a.id);
    await toolbar(app).getByRole('button', { name: 'Snooze' }).click();
    const picker = app.getByRole('dialog', { name: /Snooze/ });
    await picker.getByRole('option').first().click();
    await expect(rowById(app, a.id)).toHaveCount(0);
    await expect.poll(async () => (await settled(owner.api, a.id)).snoozedUntil).not.toBeNull();
    const snoozedA = await settled(owner.api, a.id);
    expect(Date.parse(snoozedA.snoozedUntil ?? '')).toBeGreaterThan(Date.now());

    // Custom: three days ahead at 09:30 in the owner's timezone (UTC by default).
    await openConversation(app, b.id);
    await toolbar(app).getByRole('button', { name: 'Snooze' }).click();
    const when = new Date(Date.now() + 3 * 86_400_000);
    const local = `${when.toISOString().slice(0, 10)}T09:30`;
    await app.getByLabel('Date and time').fill(local);
    await app
      .getByRole('dialog', { name: /Snooze/ })
      .getByRole('button', { name: 'Snooze' })
      .click();
    await expect
      .poll(async () => (await settled(owner.api, b.id)).snoozedUntil)
      .toBe(`${local}:00.000Z`);

    await openView(app, 'snoozed');
    await expect(rowById(app, a.id)).toHaveCount(1);
    await expect(rowById(app, b.id)).toHaveCount(1);
    expect((await apiListIds(owner.api, { view: 'snoozed' })).sort()).toEqual([a.id, b.id].sort());

    await rowById(app, b.id).click({ button: 'right' });
    await app.getByRole('menuitem', { name: 'Snooze' }).hover();
    await act(app, app.getByRole('menuitem', { name: 'Unsnooze' }));
    await expect(rowById(app, b.id)).toHaveCount(0);
    const unsnoozed = await reloadAndRead(app, owner.api, b.id);
    expect(unsnoozed.snoozedUntil).toBeNull();
    await expect.poll(() => inView(owner.api, 'inbox', b.id)).toBe(true);
  });

  test('a snooze wakes on time and the conversation returns to the open inbox', async ({
    app,
    owner,
  }) => {
    test.setTimeout(150_000);
    const [a] = await listAll(owner.api, { view: 'inbox' });
    if (!a) throw new Error('empty inbox');
    // The engine's minimum is one minute ahead.
    const until = new Date(Math.ceil((Date.now() + 62_000) / 1000) * 1000).toISOString();
    await owner.api.call('performAction', {
      body: {
        operationId: `op_wake_${Date.now()}`,
        type: 'snooze',
        conversationIds: [a.id],
        snoozeUntil: until,
      },
    });
    await expect(rowById(app, a.id)).toHaveCount(0);
    // No reload: the waker's event brings it back.
    await expect(rowById(app, a.id)).toHaveCount(1, { timeout: 100_000 });
    const woken = await settled(owner.api, a.id);
    expect(woken.snoozedUntil).toBeNull();
  });

  test('move, trash and restore, spam and not spam', async ({ app, owner }) => {
    const workId = await accountId(owner.api, 'Demo (Work)');
    const personalId = await accountId(owner.api, 'Demo (Personal)');
    const workBoxes = (await owner.api.call('listMailboxes', { query: { accountId: workId } }))
      .items;
    const harbor = workBoxes.find((m) => m.name === 'Harbor');
    if (!harbor) throw new Error('no Harbor folder');

    // Move a work inbox conversation to the Harbor folder.
    const work = (await listAll(owner.api, { view: 'inbox', accountId: workId })).find(
      (c) => !c.mailboxIds.includes(harbor.id),
    );
    if (!work) throw new Error('no work conversation');
    await openConversation(app, work.id);
    await toolbar(app).getByRole('button', { name: 'More actions' }).click();
    await app.getByRole('menuitem', { name: /^Move to…/ }).click();
    await app.getByRole('combobox', { name: 'Find a folder or label' }).fill('Harbor');
    await act(
      app,
      app
        .getByRole('listbox', { name: 'Folders and labels' })
        .getByRole('option', { name: /Harbor/ })
        .first(),
    );
    await expect(rowById(app, work.id)).toHaveCount(0);
    await settled(owner.api, work.id);
    await expect
      .poll(async () => (await apiListIds(owner.api, { mailboxId: harbor.id })).includes(work.id))
      .toBe(true);

    // Trash, then restore from the Trash view.
    const [p] = await listAll(owner.api, { view: 'inbox', accountId: personalId });
    if (!p) throw new Error('no personal conversation');
    await openConversation(app, p.id);
    await act(app, toolbar(app).getByRole('button', { name: 'Move to Trash' }));
    await expect(rowById(app, p.id)).toHaveCount(0);
    await settled(owner.api, p.id);
    await expect.poll(() => inView(owner.api, 'trash', p.id)).toBe(true);
    await openView(app, 'trash');
    await openConversation(app, p.id);
    await toolbar(app).getByRole('button', { name: 'More actions' }).click();
    await act(app, app.getByRole('menuitem', { name: 'Move to Inbox' }));
    await settled(owner.api, p.id);
    await expect.poll(() => inView(owner.api, 'inbox', p.id)).toBe(true);
    await expect.poll(() => inView(owner.api, 'trash', p.id)).toBe(false);

    // Spam (the labels account has a junk label), then not spam.
    await openView(app, 'inbox');
    await openConversation(app, p.id);
    await toolbar(app).getByRole('button', { name: 'More actions' }).click();
    await act(app, app.getByRole('menuitem', { name: 'Move to Junk' }));
    await settled(owner.api, p.id);
    await expect.poll(() => inView(owner.api, 'junk', p.id)).toBe(true);
    await openView(app, 'junk');
    await openConversation(app, p.id);
    await toolbar(app).getByRole('button', { name: 'More actions' }).click();
    await act(app, app.getByRole('menuitem', { name: 'Move to Inbox' }));
    await settled(owner.api, p.id);
    const restored = await reloadAndRead(app, owner.api, p.id);
    expect(restored.roles).toContain('inbox');
    expect(restored.roles).not.toContain('junk');
  });

  test('bulk selection: Done on three conversations, then undo', async ({ app, owner }) => {
    const ids = (await listAll(owner.api, { view: 'inbox' })).slice(0, 3).map((c) => c.id);
    for (const id of ids) await rowById(app, id).click({ modifiers: ['ControlOrMeta'] });
    const bar = app.getByRole('toolbar', { name: '3 selected' });
    await expect(bar).toBeVisible();
    await act(app, bar.getByRole('button', { name: /Done/ }));
    for (const id of ids) await expect(rowById(app, id)).toHaveCount(0);
    for (const id of ids) await settled(owner.api, id);
    const inbox = await apiListIds(owner.api, { view: 'inbox' });
    for (const id of ids) expect(inbox).not.toContain(id);
    await act(app, toasts(app).getByRole('button', { name: /Undo/ }));
    for (const id of ids) await expect(rowById(app, id)).toHaveCount(1);
    for (const id of ids) await settled(owner.api, id);
    await app.reload();
    const back = await apiListIds(owner.api, { view: 'inbox' });
    for (const id of ids) expect(back).toContain(id);
  });

  test('Mark all done: the whole inbox on the server, then one undo', async ({ app, owner }) => {
    const before = await apiListIds(owner.api, { view: 'inbox' });
    // The demo inbox fits one page; lists longer than a page are covered in apps/web/e2e.
    expect(before.length).toBeGreaterThan(10);
    await app.getByRole('button', { name: 'Mark all done' }).click();
    const dialog = app.getByRole('dialog');
    await expect(dialog.getByRole('heading')).toHaveText(
      `Mark all ${before.length.toLocaleString('en-US')} conversations done?`,
    );
    await dialog.getByRole('button', { name: 'Mark all done' }).click();
    await expect
      .poll(async () => (await apiListIds(owner.api, { view: 'inbox' })).length, {
        timeout: 15_000,
      })
      .toBe(0);
    const done = new Set(await apiListIds(owner.api, { view: 'done' }));
    for (const id of before) expect(done.has(id)).toBe(true);
    await expect(conversationList(app).getByRole('option')).toHaveCount(0);

    await toasts(app).getByRole('button', { name: /Undo/ }).click();
    await expect
      .poll(async () => (await apiListIds(owner.api, { view: 'inbox' })).length, {
        timeout: 15_000,
      })
      .toBe(before.length);
    await app.reload();
    await expect(conversationList(app).getByRole('option').first()).toBeVisible();
    expect(new Set(await apiListIds(owner.api, { view: 'inbox' }))).toEqual(new Set(before));
  });

  test('replaying an operation id is idempotent; reusing it for another request conflicts', async ({
    owner,
  }) => {
    const [c] = await listAll(owner.api, { view: 'inbox' });
    if (!c) throw new Error('empty inbox');
    const operationId = `op_replay_${Date.now()}`;
    const req = {
      operationId,
      type: c.starred ? 'unstar' : 'star',
      conversationIds: [c.id],
    } as const;
    const first = await owner.api.call('performAction', { body: req });
    await settled(owner.api, c.id);
    const second = await owner.api.call('performAction', { body: req });
    expect(second.operationId).toBe(first.operationId);
    expect(second.affectedConversationIds).toEqual(first.affectedConversationIds);
    const state = await settled(owner.api, c.id);
    expect(state.starred).toBe(!c.starred);

    const other = await owner.api.raw('performAction', {
      body: { ...req, type: 'pin' },
    });
    expect(other.status()).toBe(409);

    // Undo is idempotent too.
    const u1 = await owner.api.call('undoAction', { params: { operationId } });
    await settled(owner.api, c.id);
    const u2 = await owner.api.call('undoAction', { params: { operationId } });
    expect(u2.operationId).toBe(u1.operationId);
    expect((await settled(owner.api, c.id)).starred).toBe(c.starred);
  });

  test('a capability the folders account lacks is refused without changes', async ({ owner }) => {
    const workId = await accountId(owner.api, 'Demo (Work)');
    const work = owner.accounts.find((a) => a.id === workId);
    expect(work?.capabilities.archive).toBe(true);
    const [c] = await listAll(owner.api, { view: 'inbox', accountId: workId });
    const boxes = (await owner.api.call('listMailboxes', { query: { accountId: workId } })).items;
    const folder = boxes.find((m) => m.role === null);
    if (!c || !folder) throw new Error('no work conversation or folder');
    // Folders cannot carry labels: add_label would be a copy, never substituted.
    const res = await owner.api.raw('performAction', {
      body: {
        operationId: `op_label_${Date.now()}`,
        type: 'add_label',
        conversationIds: [c.id],
        mailboxId: folder.id,
      },
    });
    expect(res.status()).toBeGreaterThanOrEqual(400);
    const after = await settled(owner.api, c.id);
    expect(after.mailboxIds.sort()).toEqual([...c.mailboxIds].sort());
  });
});
