import { expect, test } from '@playwright/test';
import { list, openApp, rowByText } from './helpers';

test('Done removes a conversation optimistically and Undo brings it back', async ({ page }) => {
  await openApp(page);
  const row = rowByText(page, /Interview loop/);
  await row.click();
  await expect(page.locator('#reader-subject')).toHaveText(/Interview loop/);
  await page.keyboard.press('e');
  await expect(row).toHaveCount(0);
  const toast = page.getByTestId('toast').filter({ hasText: 'Marked done' });
  await expect(toast).toBeVisible();
  // The next conversation opens (afterTriage = next).
  await expect(page.locator('#reader-subject')).not.toHaveText(/Interview loop/);
  await toast.getByRole('button', { name: /Undo/ }).click();
  await expect(rowByText(page, /Interview loop/)).toHaveCount(1);
  // Done view no longer has it after undo.
  await page.getByRole('button', { name: 'Done', exact: true }).first().click();
  await expect(rowByText(page, /Interview loop/)).toHaveCount(0);
});

test('a failed action rolls back and says so', async ({ page }) => {
  await openApp(page);
  await page.evaluate(() => window.__FAKE_API__?.failNext('performAction', 'http'));
  const row = rowByText(page, /Lisbon trip/);
  await row.click();
  await page.locator('.reader-toolbar').getByRole('button', { name: 'Move to Trash' }).click();
  await expect(
    page.getByTestId('toast').filter({ hasText: /Couldn’t complete that/ }),
  ).toBeVisible();
  await expect(rowByText(page, /Lisbon trip/)).toHaveCount(1);
});

test('the server reporting failure also rolls back', async ({ page }) => {
  await openApp(page);
  await page.evaluate(() => window.__FAKE_API__?.failNext('performAction', 'result'));
  await rowByText(page, /Build #4821/).click();
  await page.keyboard.press('e');
  await expect(
    page.getByTestId('toast').filter({ hasText: /provider did not respond/i }),
  ).toBeVisible();
  await expect(rowByText(page, /Build #4821/)).toHaveCount(1);
});

test('an account without archive cannot be marked done, and says why', async ({ page }) => {
  await openApp(page);
  await rowByText(page, /周五的会议安排/).click();
  await expect(
    page.locator('.reader-toolbar').getByRole('button', { name: 'Done' }),
  ).toBeDisabled();
  await page.keyboard.press('e');
  await expect(page.getByTestId('toast').filter({ hasText: /has no archive/ })).toBeVisible();
  await expect(rowByText(page, /周五的会议安排/)).toHaveCount(1);
});

test('multi-select with cmd/ctrl-click and shift-range, then a bulk action', async ({ page }) => {
  await openApp(page);
  const mod = 'ControlOrMeta';
  await rowByText(page, /Q3 roadmap/).click({ modifiers: [mod] });
  await rowByText(page, /Build #4821/).click({ modifiers: ['Shift'] });
  const bar = page.getByRole('toolbar', { name: /selected/ });
  await expect(bar).toContainText('5 selected');
  await rowByText(page, /Issue 142/).click({ modifiers: [mod] });
  await expect(bar).toContainText('4 selected');
  await bar.getByRole('button', { name: 'Mark read' }).click();
  await expect(bar).toHaveCount(0);
  await expect(list(page).locator('.row.is-unread').filter({ hasText: 'Q3 roadmap' })).toHaveCount(
    0,
  );
  await expect(list(page).locator('.row.is-unread').filter({ hasText: 'Issue 142' })).toHaveCount(
    1,
  );
});

test('context menu offers the same actions, with app-only labels', async ({ page }) => {
  await openApp(page);
  await rowByText(page, /Lisbon trip/).click({ button: 'right' });
  const menu = page.getByRole('menu');
  await expect(menu.getByRole('menuitem', { name: /Mark done/ })).toBeVisible();
  await expect(menu.getByRole('menuitem', { name: /Pin.*App-only/ })).toBeVisible();
  await menu.getByRole('menuitem', { name: /Snooze/ }).hover();
  await page.getByRole('menuitem', { name: /Tomorrow morning/ }).click();
  await expect(page.getByTestId('toast').filter({ hasText: /Snoozed until/ })).toBeVisible();
  await expect(rowByText(page, /Lisbon trip/)).toHaveCount(0);
});
