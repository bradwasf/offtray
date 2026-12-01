import { join } from 'node:path';
import AxeBuilder from '@axe-core/playwright';
import type { Page } from '@playwright/test';
import { listAll } from '../support/data';
import { conversationList, expect, test } from '../support/fixtures';
import { FIXTURES_DIR } from '../support/paths';
import { openConversation, openView } from '../support/ui';

test.describe('hostile mail through the real pipeline', () => {
  test.use({ serverOptions: { demoFixture: join(FIXTURES_DIR, 'hostile-html.json') } });

  test('every hostile message: no script, no request to the sentinel, no navigation, no dialog', async ({
    app,
    owner,
    net,
  }) => {
    test.slow();
    // The fixture messages arrive through the mock provider and a real sync.
    let hostile: Awaited<ReturnType<typeof listAll>> = [];
    await expect
      .poll(
        async () => {
          hostile = (await listAll(owner.api, { view: 'all' })).filter((c) =>
            c.subject.startsWith('Hostile'),
          );
          return hostile.length;
        },
        { timeout: 30_000 },
      )
      .toBe(18);
    const start = app.url();
    let scriptsRan = 0;
    await app.exposeFunction('__offtrayPwned', () => {
      scriptsRan += 1;
    });
    await openView(app, 'all');
    for (const c of hostile) {
      await openConversation(app, c.id);
      await expect(app.locator('article.reader #reader-subject')).toHaveText(c.subject);
      // Let every frame settle, including images and CSS the sanitizer left.
      await app.waitForTimeout(400);
      // A frame that ran script could have touched its own document.
      for (const f of app.frames()) {
        if (f === app.mainFrame()) continue;
        const touched = await f
          .evaluate(() => document.documentElement.dataset.offtrayPwned ?? null)
          .catch(() => null);
        expect(touched, c.subject).toBeNull();
      }
    }
    expect(net.requestsTo('sentinel.invalid'), 'requests to the sentinel host').toEqual([]);
    expect(net.offOrigin, 'any off-origin request').toEqual([]);
    expect(net.dialogs).toEqual([]);
    expect(net.popups).toEqual([]);
    expect(app.url()).toBe(start);
    expect(scriptsRan).toBe(0);
    // The app itself is still alive.
    await expect(conversationList(app)).toBeVisible();
  });
});

async function scan(page: Page, label: string) {
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    // Mail content inside the sandboxed frame is the sender's, not ours.
    .exclude('[data-testid="mail-frame"]')
    .analyze();
  const summary = results.violations.map(
    (v) =>
      `${v.id}: ${v.nodes.length} (${v.nodes
        .slice(0, 3)
        .map((n) => n.target.join(' '))
        .join(' | ')})`,
  );
  expect(summary, label).toEqual([]);
}

test.describe('accessibility of the screens the real server renders', () => {
  test('setup and sign-in', async ({ page, net, server }) => {
    void net;
    await page.goto(server.origin);
    await expect(page.getByRole('heading', { name: 'Claim this server' })).toBeVisible();
    await scan(page, 'setup');
    await page.getByLabel('Setup code').fill(server.setupCode ?? '');
    await page.getByRole('button', { name: 'Claim server' }).click();
    await expect(page.getByRole('heading', { name: 'Secure your access' })).toBeVisible();
    await scan(page, 'secure step');
    await page.context().clearCookies();
    await page.evaluate(() => localStorage.clear());
    await page.reload();
    await expect(page.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
    await scan(page, 'sign-in');
  });

  test('inbox, reader, composer, settings', async ({ app, owner }) => {
    await scan(app, 'inbox');
    const [first] = await listAll(owner.api, { view: 'inbox' });
    if (!first) throw new Error('empty inbox');
    await openConversation(app, first.id);
    await app.waitForTimeout(700);
    await scan(app, 'reader');
    await app.keyboard.press('Escape');
    await app
      .getByRole('navigation', { name: 'Mailboxes' })
      .getByRole('button', { name: /^New message/ })
      .click();
    await expect(app.getByRole('combobox', { name: 'To' })).toBeVisible();
    await scan(app, 'composer');
    await app.getByRole('button', { name: /Close \(keeps the draft\)/ }).click();
    await app.getByRole('button', { name: 'Settings', exact: true }).click();
    await expect(app.getByRole('dialog', { name: 'Settings' })).toBeVisible();
    await scan(app, 'settings');
  });
});
