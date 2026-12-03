/**
 * Test fixtures for the real-server suite.
 *
 * - `server`: a fresh `offtray-server` per test (demo accounts, temp data
 *   directory, key files, free loopback port), stopped and removed after.
 * - `net`: the network guard on the test's browser context (nothing leaves
 *   the machine; off-origin requests, dialogs and popups are recorded).
 * - `api`: an anonymous API client on the same cookie jar as the page.
 * - `owner`: the server claimed through the API with the console code,
 *   recovery codes generated (setup finished), both demo accounts synced.
 * - `app`: the page on the inbox, signed in as `owner`.
 */
import { test as base, expect, type BrowserContext, type Page } from '@playwright/test';
import { writeFile } from 'node:fs/promises';
import { Api, type ResponseOf } from './api';
import { NetworkLog } from './network';
import { type LaunchOptions, ServerProcess, sleep } from './server';

export interface Owner {
  api: Api;
  recoveryCodes: string[];
  accounts: ResponseOf<'listAccounts'>['items'];
}

interface Fixtures {
  serverOptions: LaunchOptions;
  server: ServerProcess;
  net: NetworkLog;
  api: Api;
  owner: Owner;
  app: Page;
}

export const test = base.extend<Fixtures>({
  serverOptions: [{}, { option: true }],

  server: async ({ serverOptions }, use, testInfo) => {
    const server = await ServerProcess.launch(serverOptions);
    try {
      await use(server);
    } finally {
      if (testInfo.status !== testInfo.expectedStatus)
        await writeFile(testInfo.outputPath('offtray-server.log'), server.log).catch(
          () => undefined,
        );
      await server.dispose();
    }
  },

  net: async ({ context, server }, use) => {
    const log = new NetworkLog(server.origin);
    await log.attach(context);
    await use(log);
  },

  api: async ({ context, server }, use) => {
    await use(new Api(context.request, server.origin));
  },

  owner: async ({ api, server }, use) => {
    const code = server.setupCode;
    if (!code) throw new Error('the server printed no setup code');
    await api.enroll(code);
    const recovery = await api.call('regenerateRecoveryCodes');
    const accounts = await waitForSync(api);
    await use({ api, recoveryCodes: recovery.codes, accounts });
  },

  app: async ({ page, net, owner, server }, use) => {
    void net;
    // The device holds the session token of its sign-in (the cookie alone
    // never authenticates): hand the API's token to the page, as the UI
    // would have kept it after signing in.
    await page.goto(`${server.origin}/healthz`);
    await page.evaluate((t) => localStorage.setItem('offtray.session.v1', t ?? ''), owner.api.csrf);
    await page.goto(server.origin);
    await expect(conversationList(page)).toBeVisible();
    await expect(conversationList(page).getByRole('option').first()).toBeVisible();
    await use(page);
  },
});

export { expect };

/** Waits until every account finished its initial sync and history backfill. */
export async function waitForSync(api: Api, accounts = 2) {
  const deadline = Date.now() + 30_000;
  for (;;) {
    const list = (await api.call('listAccounts')).items;
    const done =
      list.length >= accounts &&
      list.every((a) => a.sync.phase === 'idle' && a.sync.coverage.complete);
    if (done) return list;
    if (Date.now() > deadline)
      throw new Error(`sync did not finish: ${JSON.stringify(list.map((a) => a.sync))}`);
    await sleep(100);
  }
}

/** A second, independent browser context guarded the same way (another device). */
export async function secondDevice(
  context: BrowserContext,
  server: ServerProcess,
): Promise<{ context: BrowserContext; page: Page; net: NetworkLog; api: Api }> {
  const browser = context.browser();
  if (!browser) throw new Error('no browser');
  const ctx = await browser.newContext({
    viewport: { width: 1440, height: 900 },
    reducedMotion: 'reduce',
    serviceWorkers: 'block',
  });
  const net = new NetworkLog(server.origin);
  await net.attach(ctx);
  const page = await ctx.newPage();
  return { context: ctx, page, net, api: new Api(ctx.request, server.origin) };
}

export const conversationList = (page: Page) =>
  page.getByRole('listbox', { name: /conversations/i });
export const rowByText = (page: Page, text: string | RegExp) =>
  conversationList(page).getByRole('option', { name: text });
