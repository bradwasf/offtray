import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test } from '@playwright/test';
import { openApp, rowByText } from './helpers';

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

for (const theme of ['dark', 'light'] as const) {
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
}

test('axe: onboarding', async ({ page }) => {
  await openApp(page, { scenario: 'empty' });
  await scan(page, 'onboarding');
});
