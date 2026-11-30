import { expect, type Page, test } from '@playwright/test';
import { fakeUrl, list } from './helpers';

const heading = (page: Page, name: RegExp) => page.getByRole('heading', { level: 1, name });

test('unreachable server: explains, retries, then loads the app', async ({ page }) => {
  await page.goto(fakeUrl({ fake: { meta: 'down' } }));
  await expect(heading(page, /Can’t reach your Offtray server/)).toBeVisible();
  await expect(page.getByText(/Nothing answered at/)).toBeVisible();
  await expect(page.getByText(/Trying again automatically in \d+ s/)).toBeVisible();
  await expect(page).toHaveTitle('Offtray');
  await page.evaluate(() => window.__FAKE_API__?.setMeta('ok'));
  await page.getByRole('button', { name: 'Try again' }).click();
  await expect(list(page)).toBeVisible();
});

test('offline is told apart from a missing server, and recovers when back online', async ({
  page,
  context,
}) => {
  await page.goto(fakeUrl({ fake: { meta: 'down' } }));
  await expect(heading(page, /Can’t reach/)).toBeVisible();
  await context.setOffline(true);
  await page.getByRole('button', { name: 'Try again' }).click();
  await expect(heading(page, /This device is offline/)).toBeVisible();
  await page.evaluate(() => window.__FAKE_API__?.setMeta('ok'));
  await context.setOffline(false);
  await expect(list(page)).toBeVisible();
});

for (const [mode, title, detail] of [
  ['html', /This isn’t an Offtray server/, /Something answered at/],
  ['foreign', /This isn’t an Offtray server/, /Nothing was sent to it/],
  [
    'old',
    /The server and this app don’t match/,
    /speaks API an earlier version; this app speaks v1/,
  ],
  ['v2', /The server and this app don’t match/, /runs Offtray 3\.0\.0 and speaks API v2/],
  ['error', /Offtray couldn’t answer/, /error 503/],
] as const) {
  test(`wrong or broken server (${mode}) gets its own explanation`, async ({ page }) => {
    await page.goto(fakeUrl({ fake: { meta: mode } }));
    await expect(heading(page, title)).toBeVisible();
    await expect(page.getByText(detail)).toBeVisible();
    // Nothing beyond /meta was requested from something that isn't a matching server.
    const routes = await page.evaluate(() => window.__FAKE_API__?.calls.map((c) => c.route));
    expect(routes).toEqual(['getMeta']);
  });
}
