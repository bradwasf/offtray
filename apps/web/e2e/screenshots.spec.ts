import { expect, type Page, test } from '@playwright/test';
import { openApp, rowByText } from './helpers';

/** Design review captures (synthetic data only). Written to apps/web/screenshots (git-ignored). */
const OUT = 'screenshots';
const shot = (page: Page, name: string) => page.screenshot({ path: `${OUT}/${name}.png` });

async function images(page: Page) {
  // Remote images are fabricated: answer them locally, never from the network.
  await page.context().route(/images\.fieldnotes\.example\.com/, (route) =>
    route.fulfill({
      contentType: 'image/svg+xml',
      body: '<svg xmlns="http://www.w3.org/2000/svg" width="560" height="280"><rect width="100%" height="100%" fill="#d9d2c3"/><circle cx="420" cy="90" r="40" fill="#efe7d6"/><path d="M0 220 L140 150 L260 210 L380 130 L560 230 L560 280 L0 280Z" fill="#b8ad97"/></svg>',
    }),
  );
}

for (const theme of ['dark', 'light'] as const) {
  test.describe(theme, () => {
    test.beforeEach(async ({ page }) => {
      await page.clock.setFixedTime(new Date('2026-12-01T16:20:00'));
      await images(page);
    });

    test('inbox with reader', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Q3 roadmap/).click();
      await expect(page.locator('.message').last()).toBeVisible();
      await page.waitForTimeout(900);
      await page.mouse.move(700, 600);
      await shot(page, `${theme}-01-inbox-reader`);
    });

    test('html newsletter on paper with blocked images', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Issue 142/).click();
      await page.waitForTimeout(900);
      await shot(page, `${theme}-02-newsletter-blocked`);
      await page.getByRole('button', { name: 'Load images' }).click();
      await page.waitForTimeout(900);
      await shot(page, `${theme}-03-newsletter-images`);
    });

    test('compose reply', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Lisbon trip/).click();
      await expect(page.locator('.message').last()).toBeVisible();
      await page.keyboard.press('r');
      const composer = page.getByTestId('composer');
      await composer
        .getByRole('textbox', { name: 'Message' })
        .pressSequentially('The second one looks perfect. Balcony wins. ');
      await page.waitForTimeout(1500);
      await shot(page, `${theme}-04-compose`);
    });

    test('command palette', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Interview loop/).click();
      await page.keyboard.press('ControlOrMeta+k');
      await page.keyboard.type('mar');
      await page.waitForTimeout(300);
      await shot(page, `${theme}-05-palette`);
    });

    test('search', async ({ page }) => {
      await openApp(page, { theme });
      await page.keyboard.press('/');
      await page.keyboard.type('from:maya has:attachment');
      await page.keyboard.press('Enter');
      await page.waitForTimeout(600);
      await rowByText(page, /Q3 roadmap/).click();
      await page.waitForTimeout(700);
      await shot(page, `${theme}-06-search`);
    });

    test('settings', async ({ page }) => {
      await openApp(page, { theme });
      await page.keyboard.press('ControlOrMeta+,');
      await page.waitForTimeout(300);
      await shot(page, `${theme}-07-settings-appearance`);
      await page
        .getByRole('dialog', { name: 'Settings' })
        .getByRole('button', { name: 'Accounts' })
        .click();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-08-settings-accounts`);
    });

    test('selection and context menu', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Q3 roadmap/).click({ modifiers: ['ControlOrMeta'] });
      await rowByText(page, /Build #4821/).click({ modifiers: ['Shift'] });
      await rowByText(page, /Lisbon trip/).click({ button: 'right' });
      await page.waitForTimeout(300);
      await shot(page, `${theme}-09-selection-menu`);
    });

    test('compact density', async ({ page }) => {
      await openApp(page, { theme, density: 'compact' });
      await rowByText(page, /Lisbon trip/).click();
      await page.waitForTimeout(800);
      await shot(page, `${theme}-10-compact`);
    });

    for (const width of [1100, 820, 600, 390]) {
      test(`width ${width}`, async ({ page }) => {
        await page.setViewportSize({ width, height: width < 700 ? 844 : 860 });
        await openApp(page, { theme });
        await shot(page, `${theme}-11-w${width}-list`);
        await rowByText(page, /Q3 roadmap/).click();
        await page.waitForTimeout(900);
        await shot(page, `${theme}-12-w${width}-reader`);
      });
    }

    test('onboarding', async ({ page }) => {
      await openApp(page, { theme, scenario: 'empty' });
      await expect(page.getByRole('heading', { name: /Welcome/ })).toBeVisible();
      await shot(page, `${theme}-13-onboarding`);
    });

    test('empty and shortcuts', async ({ page }) => {
      await openApp(page, { theme });
      await page.getByRole('button', { name: 'More' }).click();
      await page.getByRole('button', { name: 'Trash' }).click();
      await page.keyboard.press('Shift+U');
      await page.waitForTimeout(500);
      await shot(page, `${theme}-14-empty-filtered`);
      await page.keyboard.press('Shift+?');
      await page.waitForTimeout(300);
      await shot(page, `${theme}-15-shortcuts`);
    });
  });
}
