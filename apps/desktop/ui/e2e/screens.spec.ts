import { expect, test, type Page } from '@playwright/test';
import { fileURLToPath } from 'node:url';

const out = (name: string) =>
  fileURLToPath(new URL(`../../screenshots/${name}.png`, import.meta.url));

const themes = ['dark', 'light'] as const;

async function snap(page: Page, path: string, fullPage = false) {
  await page.screenshot({ path, fullPage, animations: 'disabled' });
}

async function open(page: Page, scenario: string, theme: string) {
  await page.goto(`/?scenario=${scenario}&theme=${theme}`);
  await page.locator('main').first().waitFor();
}

for (const theme of themes) {
  test.describe(theme, () => {
    test('welcome', async ({ page }) => {
      await open(page, 'welcome', theme);
      await expect(page.getByRole('heading', { level: 1 })).toHaveText('Offtray');
      await snap(page, out(`01-welcome-${theme}`));
    });

    test('this mac', async ({ page }) => {
      await open(page, 'welcome', theme);
      await page.getByRole('button', { name: /On this Mac/ }).click();
      await expect(
        page.getByRole('heading', { name: 'Run your server on this Mac' }),
      ).toBeVisible();
      await snap(page, out(`02-this-mac-${theme}`));
      await page.getByRole('button', { name: 'Create keys and start the server' }).click();
      await expect(page.getByText('Start your server')).toBeVisible();
      await page.waitForTimeout(1000);
      await snap(page, out(`03-this-mac-progress-${theme}`));
    });

    test('remote: empty, error, found', async ({ page }) => {
      await open(page, 'welcome', theme);
      await page.getByRole('button', { name: /On a server I host/ }).click();
      await snap(page, out(`04-remote-${theme}`));
      const field = page.getByLabel('Server address');
      await field.fill('https://expired.example.com');
      await page.getByRole('button', { name: 'Check server' }).click();
      await expect(page.getByRole('alert')).toContainText('Certificate problem');
      await snap(page, out(`05-remote-error-${theme}`));
      await field.fill('http://192.0.2.10:8080');
      await page.getByRole('button', { name: 'Check server' }).click();
      await expect(page.getByRole('alert')).toContainText('plain http://');
      await snap(page, out(`06-remote-not-https-${theme}`));
      await field.fill('mail.example.com');
      await page.getByRole('button', { name: 'Check server' }).click();
      await expect(page.getByText('server found')).toBeVisible();
      await snap(page, out(`07-remote-found-${theme}`), true);
    });

    test('guide', async ({ page }) => {
      await open(page, 'welcome', theme);
      await page.getByRole('button', { name: /don't have a server/ }).click();
      await expect(
        page.getByRole('heading', { name: "You don't need a server yet" }),
      ).toBeVisible();
      await snap(page, out(`08-guide-${theme}`));
    });

    test('servers and removal', async ({ page }) => {
      await open(page, 'servers', theme);
      await expect(page.getByRole('heading', { name: 'Servers' })).toBeVisible();
      await snap(page, out(`09-servers-${theme}`));
      await page.getByRole('button', { name: 'Remove This Mac' }).click();
      await page.getByRole('button', { name: 'Stop and remove…' }).click();
      await expect(page.getByRole('dialog')).toContainText('Keep the encrypted data?');
      await snap(page, out(`10-remove-local-keep-${theme}`));
    });

    test('settings', async ({ page }) => {
      await open(page, 'running', theme);
      await expect(page.getByRole('heading', { name: 'Settings' })).toBeVisible();
      await snap(page, out(`11-settings-${theme}`), true);
    });

    test('status: starting and crashed', async ({ page }) => {
      await open(page, 'starting', theme);
      await snap(page, out(`12-status-starting-${theme}`));
      await open(page, 'crashed', theme);
      await expect(page.getByRole('button', { name: 'Show Logs' })).toBeVisible();
      await snap(page, out(`13-status-crashed-${theme}`));
    });

    test('narrow window', async ({ page }) => {
      await page.setViewportSize({ width: 560, height: 560 });
      await open(page, 'servers', theme);
      await snap(page, out(`14-servers-narrow-${theme}`));
    });
  });
}
