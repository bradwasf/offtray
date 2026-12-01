import { conversationList, expect, test } from '../support/fixtures';
import { apiListIds, collectListIds, openMailbox, openView, sidebar, sorted } from '../support/ui';

test.describe('inbox and views against the real server', () => {
  test('both demo accounts with the server’s unread counts', async ({ app, owner }) => {
    const counts = await owner.api.call('getViewCounts');
    const nav = sidebar(app);
    expect(owner.accounts.map((a) => a.displayName).sort()).toEqual([
      'Demo (Personal)',
      'Demo (Work)',
    ]);
    const inbox = counts.unified.inbox ?? 0;
    expect(inbox).toBeGreaterThan(0);
    await expect(
      nav
        .getByRole('list', { name: 'Views' })
        .getByRole('button', { name: `Inbox ${inbox} unread` }),
    ).toBeVisible();
    for (const a of owner.accounts) {
      const n = counts.accounts[a.id] ?? 0;
      await expect(
        nav.getByRole('button', { name: `${a.displayName} ${n} unread`, exact: true }),
      ).toBeVisible();
    }
    // The unread inbox count is the number of unread inbox conversations the list shows.
    const unreadInbox = await apiListIds(owner.api, { view: 'inbox', unread: true });
    expect(unreadInbox.length).toBe(inbox);
  });

  test('every unified view lists exactly what the server lists, through infinite scroll', async ({
    app,
    owner,
  }) => {
    test.slow();
    for (const view of ['inbox', 'unread', 'done', 'sent', 'drafts', 'trash', 'all'] as const) {
      await openView(app, view);
      const ui = await collectListIds(app);
      const server = await apiListIds(owner.api, { view });
      expect(sorted(ui), `view ${view}`).toEqual(sorted(server));
      if (view === 'all') expect(server.length).toBeGreaterThan(100);
    }
  });

  test('filters narrow the list exactly like the server', async ({ app, owner }) => {
    await openView(app, 'all');
    for (const [label, chip, query] of [
      ['Unread', 'Unread', { unread: true }],
      ['Starred', 'Starred', { starred: true }],
      ['With attachments', 'Attachments', { hasAttachment: true }],
    ] as const) {
      await app.getByRole('button', { name: 'Filter' }).click();
      await app.getByRole('menuitemcheckbox', { name: new RegExp(label) }).click();
      await app.keyboard.press('Escape');
      const ui = await collectListIds(app);
      const server = await apiListIds(owner.api, { view: 'all', ...query });
      expect(server.length, label).toBeGreaterThan(0);
      expect(sorted(ui), label).toEqual(sorted(server));
      await app.getByRole('button', { name: `Remove filter ${chip}` }).click();
    }
  });

  test('per-account mailboxes: labels on Personal, folders on Work', async ({ app, owner }) => {
    const personal = owner.accounts.find((a) => a.displayName === 'Demo (Personal)');
    const work = owner.accounts.find((a) => a.displayName === 'Demo (Work)');
    if (!personal || !work) throw new Error('demo accounts missing');
    const mailboxes = (await owner.api.call('listMailboxes', { query: { accountId: personal.id } }))
      .items;
    const workBoxes = (await owner.api.call('listMailboxes', { query: { accountId: work.id } }))
      .items;
    expect(mailboxes.every((m) => m.kind === 'label')).toBe(true);
    expect(workBoxes.every((m) => m.kind === 'folder')).toBe(true);
    expect(workBoxes.some((m) => m.role === 'archive')).toBe(true);

    for (const [account, boxes, names] of [
      ['Demo (Personal)', mailboxes, ['Travel', 'Renovation']],
      ['Demo (Work)', workBoxes, ['Archive', 'Harbor']],
    ] as const) {
      for (const name of names) {
        const box = boxes.find((m) => m.name === name);
        if (!box) throw new Error(`${account} has no ${name}`);
        await openMailbox(app, account, name);
        await expect(app.locator('.list-header__title')).toContainText(name);
        const ui = await collectListIds(app);
        const server = await apiListIds(owner.api, { mailboxId: box.id });
        expect(server.length, `${account}/${name}`).toBeGreaterThan(0);
        expect(sorted(ui), `${account}/${name}`).toEqual(sorted(server));
      }
    }
  });

  test('narrowing a unified view to one account', async ({ app, owner }) => {
    const work = owner.accounts.find((a) => a.displayName === 'Demo (Work)');
    if (!work) throw new Error('no work account');
    await sidebar(app)
      .getByRole('button', { name: /^Demo \(Work\)/ })
      .click();
    await expect(app.locator('.list-header__context')).toHaveText('Demo (Work)');
    const ui = await collectListIds(app);
    const server = await apiListIds(owner.api, { view: 'inbox', accountId: work.id });
    expect(sorted(ui)).toEqual(sorted(server));
    await expect(conversationList(app)).toBeVisible();
  });
});
