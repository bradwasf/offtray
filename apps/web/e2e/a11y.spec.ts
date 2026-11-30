import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test } from '@playwright/test';
import { fakeUrl, openApp, openSettings, rowByText } from './helpers';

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

const h1 = (page: Page, name: string | RegExp) => page.getByRole('heading', { level: 1, name });

for (const theme of ['dark', 'light'] as const) {
  test.describe(theme, () => {
    test.beforeEach(async ({ page }) => {
      // Screens before sign-in follow the OS appearance; the app follows the preference.
      await page.emulateMedia({ colorScheme: theme });
    });

    test(`axe: inbox and reader (${theme})`, async ({ page }) => {
      await openApp(page, { theme });
      await scan(page, 'inbox');
      await rowByText(page, /Q3 roadmap/).click();
      await expect(page.locator('#reader-subject')).toBeVisible();
      await page.waitForTimeout(700);
      await scan(page, 'reader');
    });

    test(`axe: composer, palette, settings (${theme})`, async ({ page }) => {
      await openApp(page, { theme });
      await page.keyboard.press('c');
      await expect(page.getByTestId('composer')).toBeVisible();
      await page.waitForTimeout(300);
      await scan(page, 'composer');
      await page.getByTestId('composer').getByRole('button', { name: /Close/ }).click();
      await page.keyboard.press('ControlOrMeta+k');
      await page.waitForTimeout(250);
      await scan(page, 'palette');
      await page.keyboard.press('Escape');
      await page.keyboard.press('ControlOrMeta+,');
      await page.waitForTimeout(300);
      await scan(page, 'settings');
    });

    test(`axe: boot errors (${theme})`, async ({ page }) => {
      await page.goto(fakeUrl({ fake: { meta: 'down' } }));
      await expect(h1(page, /Can’t reach/)).toBeVisible();
      await scan(page, 'unreachable');
      await page.goto(fakeUrl({ fake: { meta: 'v2' } }));
      await expect(h1(page, /don’t match/)).toBeVisible();
      await scan(page, 'incompatible');
    });

    test(`axe: sign in (${theme})`, async ({ page }) => {
      await page.goto(fakeUrl({ fake: { auth: 'signed-out', lockout: 60 } }));
      await expect(h1(page, 'Sign in')).toBeVisible();
      await scan(page, 'sign in');
      await page.getByRole('button', { name: /Use a recovery code/ }).click();
      await expect(h1(page, 'Use a recovery code')).toBeVisible();
      await scan(page, 'recovery code');
      await page.getByRole('button', { name: /Other ways/ }).click();
      await page.getByRole('button', { name: /Enter a pairing code/ }).click();
      const field = page.getByLabel('Pairing code');
      for (let i = 0; i < 5; i += 1) {
        await field.fill(`ZZZZ-ZZZZ-ZZZ${i}`);
        await page.getByRole('button', { name: 'Sign in', exact: true }).click();
        await page.waitForTimeout(60);
      }
      await expect(page.getByTestId('lockout')).toBeVisible();
      await scan(page, 'lockout');
    });

    test(`axe: first-run setup (${theme})`, async ({ page }) => {
      await page.goto(fakeUrl({ scenario: 'empty', theme, fake: { auth: 'needs-owner' } }));
      await expect(h1(page, 'Claim this server')).toBeVisible();
      await page.getByLabel('Setup code').fill('WRONG-CODE-000');
      await page.keyboard.press('Enter');
      await expect(page.getByText(/didn’t match/)).toBeVisible();
      await scan(page, 'claim');
      const code = await page.evaluate(() => window.__FAKE_API__?.setupCode ?? '');
      await page.getByLabel('Setup code').fill(code);
      await page.getByRole('button', { name: 'Claim server' }).click();
      await expect(h1(page, 'Secure your access')).toBeVisible();
      await scan(page, 'secure');
      await page.getByRole('button', { name: 'Show my recovery codes' }).click();
      await expect(page.getByTestId('recovery-codes')).toBeVisible();
      await scan(page, 'recovery codes');
      await page.getByLabel('I saved these codes somewhere safe').check();
      await page.getByRole('button', { name: 'Continue' }).click();
      await expect(h1(page, 'Reach it from your other devices')).toBeVisible();
      await page.getByLabel('Add an address').fill('http://x.example.com');
      await page.getByLabel('Add an address').press('Enter');
      await scan(page, 'remote access');
      await page.getByRole('button', { name: 'Skip for now' }).click();
      await expect(h1(page, 'Add your mail')).toBeVisible();
      await scan(page, 'add mail');
      await page.getByRole('button', { name: /Gmail/ }).click();
      await scan(page, 'gmail');
      await page.getByRole('button', { name: 'All providers' }).click();
      await page.getByRole('button', { name: /Explore with demo data/ }).click();
      await expect(h1(page, 'You’re all set')).toBeVisible();
      await scan(page, 'done');
    });

    test(`axe: devices & security and hosting (${theme})`, async ({ page }) => {
      await openApp(page, { theme });
      const settings = await openSettings(page, 'Devices & security');
      await settings.getByRole('button', { name: 'Add a device' }).click();
      await expect(settings.getByTestId('pairing-code')).toBeVisible();
      await scan(page, 'devices & security');
      await settings.getByRole('navigation').getByRole('button', { name: 'Hosting' }).click();
      await expect(settings.getByLabel('Add an address')).toBeVisible();
      await scan(page, 'hosting');
    });
  });
}
