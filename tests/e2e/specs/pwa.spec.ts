import type { Page, Response } from '@playwright/test';
import { listAll } from '../support/data';
import { conversationList, expect, test } from '../support/fixtures';
import { openConversation, openView } from '../support/ui';

/**
 * The installable web app against the real server: the worker and the
 * manifest come with the right headers, the worker keeps only the app shell
 * (never an API response, an attachment or a message body), the shell opens
 * when the server can't be reached, and a session's end leaves no cache but
 * the shell.
 */

/** Waits until the service worker controls the page (it claims open pages when it activates). */
async function controlled(page: Page): Promise<void> {
  await page.evaluate(() => navigator.serviceWorker.ready);
  await expect.poll(() => page.evaluate(() => !!navigator.serviceWorker.controller)).toBe(true);
}

/** Every cache and the paths stored in it. */
const cacheContents = (page: Page) =>
  page.evaluate(async () => {
    const out: Record<string, string[]> = {};
    for (const name of await caches.keys()) {
      const cache = await caches.open(name);
      out[name] = (await cache.keys()).map((r) => {
        const u = new URL(r.url);
        return u.pathname + u.search;
      });
    }
    return out;
  });

const SHELL_PATH = /^\/$|^\/manifest\.webmanifest$|^\/assets\/[A-Za-z0-9][A-Za-z0-9._-]*$/;

function expectShellOnly(contents: Record<string, string[]>): void {
  const names = Object.keys(contents);
  expect(names.length).toBeGreaterThan(0);
  for (const name of names) {
    expect(name).toMatch(/^offtray-shell-[0-9a-f]{16}$/);
    for (const path of contents[name] ?? []) {
      expect(path, `${name} holds ${path}`).toMatch(SHELL_PATH);
      expect(path.startsWith('/api')).toBe(false);
    }
  }
}

test.describe('installable web app against the real server', () => {
  // The suite blocks service workers so that its network guard sees every
  // request; these tests are about the worker. Their pages load only the
  // server's own origin (remote images stay blocked by the frame's CSP).
  test.use({ serviceWorkers: 'allow' });

  test('worker, manifest and page headers', async ({ app, server }) => {
    const sw = await app.request.get(`${server.origin}/sw.js`, {
      headers: { 'Service-Worker': 'script' },
    });
    expect(sw.status()).toBe(200);
    const h = sw.headers();
    expect(h['cache-control']).toBe('no-store');
    expect(h['content-type']).toBe('text/javascript; charset=utf-8');
    expect(h['content-security-policy']).toMatch(/^default-src 'none'; connect-src 'self';/);
    expect(h['x-content-type-options']).toBe('nosniff');
    expect(h['service-worker-allowed']).toBeUndefined();
    const body = await sw.text();
    // The worker carries the shell's file list and never names an API path.
    expect(body).toContain('/manifest.webmanifest');
    expect(body).not.toMatch(/"\/api\/v1\//);

    const m = await app.request.get(`${server.origin}/manifest.webmanifest`);
    expect(m.status()).toBe(200);
    expect(m.headers()['content-type']).toBe('application/manifest+json');
    const manifest = (await m.json()) as Record<string, unknown>;
    expect(manifest).toMatchObject({ start_url: '/', scope: '/', display: 'standalone' });

    const index = await app.request.get(`${server.origin}/`);
    const csp = index.headers()['content-security-policy'] ?? '';
    expect(csp).toContain("worker-src 'self'");
    expect(csp).toContain("manifest-src 'self'");
    expect(index.headers()['cache-control']).toBe('no-store');
    await expect(app.locator('link[rel="manifest"]')).toHaveAttribute(
      'href',
      '/manifest.webmanifest',
    );
  });

  test('the worker keeps only the shell: no API response, attachment or body after browsing mail', async ({
    app,
    owner,
  }) => {
    const fromWorker: string[] = [];
    app.on('response', (r: Response) => {
      if (new URL(r.url()).pathname.startsWith('/api/') && r.fromServiceWorker())
        fromWorker.push(new URL(r.url()).pathname);
    });
    await controlled(app);
    expect(await app.evaluate(() => navigator.serviceWorker.controller?.scriptURL)).toMatch(
      /\/sw\.js$/,
    );

    // Browse: several conversations (bodies), one with an attachment (downloaded), search.
    const withAttachment = await listAll(owner.api, { view: 'inbox', hasAttachment: true });
    const inbox = await listAll(owner.api, { view: 'inbox' });
    await openView(app, 'inbox');
    for (const c of inbox.slice(0, 3)) await openConversation(app, c.id);
    const target = withAttachment[0];
    if (target) {
      await openConversation(app, target.id);
      const button = app
        .locator('article.reader')
        .getByRole('button', { name: /^Download / })
        .first();
      if (await button.count()) {
        const download = app.waitForEvent('download');
        await button.click();
        await download;
      }
    }
    // A reload goes through the worker (network first) and still stores nothing new.
    await app.reload();
    await expect(conversationList(app)).toBeVisible();

    expectShellOnly(await cacheContents(app));
    expect(fromWorker, 'API responses answered by the worker').toEqual([]);
  });

  test('offline: the shell opens from the cache, says so, shows no mail, and recovers', async ({
    app,
    owner,
    context,
  }) => {
    const subject = (await listAll(owner.api, { view: 'inbox' }))[0]?.subject ?? '';
    expect(subject).not.toBe('');
    await controlled(app);
    await context.setOffline(true);
    await app.reload();
    await expect(
      app.getByRole('heading', { level: 1, name: 'This device is offline' }),
    ).toBeVisible();
    await expect(conversationList(app)).toHaveCount(0);
    await expect(app.getByText(subject)).toHaveCount(0);
    await context.setOffline(false);
    // Back online: it checks again by itself.
    await expect(conversationList(app)).toBeVisible({ timeout: 20_000 });
  });

  test('signing out leaves no cache but the shell', async ({ app }) => {
    await controlled(app);
    // Plant what must never survive a session: a stray cache and an API response in the shell cache.
    await app.evaluate(async () => {
      const stray = await caches.open('stray-cache');
      await stray.put('/api/v1/accounts', new Response('{"items":[]}'));
      const shell = (await caches.keys()).find((n) => n.startsWith('offtray-shell-'));
      if (!shell) throw new Error('no shell cache');
      await (await caches.open(shell)).put('/api/v1/conversations', new Response('{}'));
    });
    await app.getByRole('button', { name: 'Settings', exact: true }).click();
    const settings = app.getByRole('dialog', { name: 'Settings' });
    await settings
      .getByRole('navigation', { name: 'Settings sections' })
      .getByRole('button', { name: 'Devices & security' })
      .click();
    await settings
      .getByRole('listitem')
      .filter({ hasText: 'This device' })
      .getByRole('button', { name: 'Sign out' })
      .click();
    await app.getByRole('dialog').getByRole('button', { name: 'Sign out' }).click();
    await expect(app.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
    // Opening a cache from a stale list of names can recreate it after
    // sign-out deletes it. Only inspect the contents once cleanup finishes.
    await expect.poll(() => app.evaluate(() => caches.keys())).not.toContain('stray-cache');
    expectShellOnly(await cacheContents(app));
  });
});
