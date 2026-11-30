import { expect, test } from '@playwright/test';
import { list, openApp, rowByText } from './helpers';

test('list keyboard navigation with aria-activedescendant', async ({ page }) => {
  await openApp(page);
  await list(page).focus();
  await page.keyboard.press('ArrowDown');
  await page.keyboard.press('ArrowDown');
  await expect(list(page)).toHaveAttribute('aria-activedescendant', /^conv-/);
  await page.keyboard.press('Enter');
  await expect(page.locator('#reader-subject')).toBeVisible();
  const first = await page.locator('#reader-subject').textContent();
  await page.keyboard.press('j');
  await expect(page.locator('#reader-subject')).not.toHaveText(first ?? '');
  await page.keyboard.press('k');
  await expect(page.locator('#reader-subject')).toHaveText(first ?? '');
  await page.keyboard.press('Escape');
  await expect(page.locator('#reader-subject')).toHaveCount(0);
});

test('single-key shortcuts never fire while typing', async ({ page }) => {
  await openApp(page);
  await rowByText(page, /Lisbon trip/).click();
  await page.keyboard.press('/');
  const search = page.getByRole('combobox', { name: 'Search mail' });
  await expect(search).toBeFocused();
  await search.pressSequentially('ehs#u');
  await expect(search).toHaveValue('ehs#u');
  await expect(rowByText(page, /Lisbon trip/)).toHaveCount(1);
  await expect(page.getByTestId('toast')).toHaveCount(0);
});

test('command palette runs commands and shortcuts overlay lists them', async ({ page }) => {
  await openApp(page);
  await page.keyboard.press('ControlOrMeta+k');
  const palette = page
    .getByRole('dialog')
    .filter({ has: page.getByRole('combobox', { name: 'Command' }) });
  await expect(palette).toBeVisible();
  await page.keyboard.type('go to sent');
  await page.keyboard.press('Enter');
  await expect(page.locator('.list-header__title')).toContainText('Sent');
  await page.keyboard.press('Shift+?');
  await expect(page.getByRole('dialog', { name: 'Keyboard shortcuts' })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.keyboard.press('g');
  await page.keyboard.press('i');
  await expect(page.locator('.list-header__title')).toContainText('Inbox');
});

test('native menu commands arrive as shell-command events', async ({ page }) => {
  await openApp(page);
  await page.evaluate(() =>
    window.dispatchEvent(new CustomEvent('shell-command', { detail: 'compose' })),
  );
  await expect(page.getByTestId('composer')).toBeVisible();
  await page.evaluate(() =>
    window.dispatchEvent(new CustomEvent('shell-command', { detail: 'rm -rf' })),
  );
  await page.evaluate(() =>
    window.dispatchEvent(new CustomEvent('shell-command', { detail: 'settings' })),
  );
  await expect(page.getByRole('dialog', { name: 'Settings' })).toBeVisible();
});

test('search shows interpreted filters, warnings and the coverage note', async ({ page }) => {
  await openApp(page);
  await page.keyboard.press('/');
  await page.keyboard.type('from:maya is:unread colour:blue roadmap');
  await page.keyboard.press('Enter');
  await expect(rowByText(page, /Q3 roadmap/)).toHaveCount(1);
  await expect(page.locator('.search-summary')).toContainText('from');
  await expect(page.locator('.search-summary')).toContainText('Ignored unknown filter');
  await expect(page.locator('.search-summary')).toContainText(
    'Searches mail stored on this server',
  );
});
