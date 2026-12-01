import { expect, test } from '@playwright/test';
import { fakeUrl, installShell, openApp, openSettings, rowByText, shellMessages } from './helpers';

type Msg = { type: string; enabled?: boolean };

test('bridge: ui_ready, remote images on only while the message is on screen', async ({ page }) => {
  await page.context().route(/images\.fieldnotes\.example\.com/, (route) =>
    route.fulfill({
      contentType: 'image/svg+xml',
      body: '<svg xmlns="http://www.w3.org/2000/svg"/>',
    }),
  );
  await installShell(page);
  await openApp(page);
  await expect
    .poll(async () => (await shellMessages(page)) as Msg[])
    .toContainEqual({ type: 'ui_ready' });

  await rowByText(page, /Issue 142/).click();
  await page.getByRole('button', { name: 'Load images' }).click();
  await expect
    .poll(async () =>
      ((await shellMessages(page)) as Msg[]).filter((m) => m.type === 'remote_images'),
    )
    .toEqual([{ type: 'remote_images', enabled: true }]);

  // Leaving the message turns it off again.
  await rowByText(page, /Lisbon trip/).click();
  await expect
    .poll(async () =>
      ((await shellMessages(page)) as Msg[]).filter((m) => m.type === 'remote_images'),
    )
    .toEqual([
      { type: 'remote_images', enabled: true },
      { type: 'remote_images', enabled: false },
    ]);
});

test('bridge: native host settings button in desktop host mode', async ({ page }) => {
  await installShell(page);
  await openApp(page);
  const settings = await openSettings(page, 'Hosting');
  await settings.getByRole('button', { name: 'Open server settings…' }).click();
  expect(await shellMessages(page)).toContainEqual({ type: 'show_host_settings' });
});

test('bridge: menu commands still arrive as shell-command events', async ({ page }) => {
  await installShell(page);
  await openApp(page);
  await page.evaluate(() =>
    window.dispatchEvent(new CustomEvent('shell-command', { detail: 'settings' })),
  );
  await expect(page.getByRole('dialog', { name: 'Settings' })).toBeVisible();
});

test('desktop client mode: a shell window on a headless server offers sign-in', async ({
  page,
}) => {
  await installShell(page);
  await page.goto(fakeUrl({ fake: { auth: 'signed-out', mode: 'headless' } }));
  await expect(page.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'This window isn’t signed in' })).toHaveCount(0);
  await expect(page.locator('.drag-strip')).toHaveAttribute('data-tauri-drag-region', '');
});

test('boot screens in the shell keep the drag strip clear', async ({ page }) => {
  await installShell(page);
  await page.goto(fakeUrl({ fake: { auth: 'signed-out', mode: 'desktop-host' } }));
  // Desktop host mode with no session: the app is expected to sign the window in.
  await expect(
    page.getByRole('heading', { level: 1, name: 'This window isn’t signed in' }),
  ).toBeVisible();
  const strip = page.locator('.drag-strip');
  await expect(strip).toHaveAttribute('data-tauri-drag-region', '');
  const topmost = await page.evaluate(() =>
    Math.min(
      ...[...document.querySelectorAll('button, input, a[href]')]
        .map((el) => el.getBoundingClientRect())
        .filter((r) => r.width > 0 && r.bottom > 0)
        .map((r) => r.top),
    ),
  );
  expect(topmost).toBeGreaterThanOrEqual(28);
});
