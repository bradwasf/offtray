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

test('Mark all done clears the whole inbox, not only the loaded rows, with one Undo', async ({
  page,
}) => {
  await openApp(page, { scenario: 'large' });
  await page.getByRole('button', { name: 'Mark all done' }).click();
  const dialog = page.getByRole('dialog');
  const title = dialog.getByRole('heading');
  await expect(title).toHaveText(/^Mark all [\d,]+ conversations done\?$/);
  const count = Number((await title.innerText()).replace(/[^\d]/g, ''));
  // More than one page of the list and more than one action request.
  expect(count).toBeGreaterThan(500);
  // The account without an archive is left out, and the dialog says so.
  await expect(dialog).toContainText(/Not included: .* no archive/);
  await dialog.getByRole('button', { name: 'Mark all done' }).click();

  // Several list pages and several action requests: allow for a busy machine.
  const slow = { timeout: 15_000 };
  const toast = page.getByTestId('toast').filter({ hasText: 'Marked done' });
  await expect(toast).toContainText(`${count} conversations`, slow);
  await expect(rowByText(page, /Interview loop/)).toHaveCount(0);
  await expect(rowByText(page, /周五的会议安排/)).toHaveCount(1);

  await toast.getByRole('button', { name: /Undo/ }).click();
  await expect(rowByText(page, /Interview loop/)).toHaveCount(1, slow);
  await page.getByRole('button', { name: 'Done', exact: true }).first().click();
  await expect(rowByText(page, /Interview loop/)).toHaveCount(0);
});

test('Mark all done asks first, and Cancel changes nothing', async ({ page }) => {
  await openApp(page);
  await page.getByRole('button', { name: 'Mark all done' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Nothing is deleted');
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(rowByText(page, /Interview loop/)).toHaveCount(1);
  await expect(page.getByTestId('toast')).toHaveCount(0);
});

test('Mark all done covers only what an active filter shows', async ({ page }) => {
  await openApp(page);
  await page.keyboard.press('Shift+U');
  await expect(page.getByRole('button', { name: 'Remove filter Unread' })).toBeVisible();
  await page.getByRole('button', { name: 'Mark all done' }).click();
  const dialog = page.getByRole('dialog');
  await expect(dialog).toContainText('Only what the current filter shows is included (unread)');
  // Unread mail of the account without an archive stays; the dialog counts it.
  const skipped = Number(/Not included: (\d+)/.exec(await dialog.innerText())?.[1] ?? 0);
  await dialog.getByRole('button', { name: 'Mark all done' }).click();
  await expect(page.getByTestId('toast').filter({ hasText: 'Marked done' })).toBeVisible();
  await expect(list(page).locator('.row.is-unread')).toHaveCount(skipped);
  // Read mail was not touched: it is still in the inbox once the filter is off.
  await page.keyboard.press('Shift+U');
  await expect(list(page).locator('.row:not(.is-unread)').first()).toBeVisible();
  await expect(page.getByRole('button', { name: `Inbox ${skipped} unread` })).toBeVisible();
});

test('Mark all done is offered in the inbox and from the palette, not in Done', async ({
  page,
}) => {
  await openApp(page);
  await page.keyboard.press('ControlOrMeta+k');
  await page.keyboard.type('mark all');
  await expect(page.getByRole('option', { name: /Mark all done/ })).toBeVisible();
  await page.keyboard.press('Escape');
  await page.getByRole('button', { name: 'Done', exact: true }).first().click();
  await expect(page.getByRole('heading', { name: /^Done/ })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Mark all done' })).toHaveCount(0);
});

test('Mark unread on the open conversation stays unread', async ({ page }) => {
  await openApp(page);
  const row = list(page).locator('.row.is-unread').first();
  const subject = (await row.locator('.row__subject').innerText()).trim();
  await row.click();
  const opened = list(page).getByRole('option', { selected: true });
  // Opening marks it read after a short dwell.
  await expect(opened).not.toHaveClass(/is-unread/);
  await page.locator('.reader-toolbar').getByRole('button', { name: 'Mark unread' }).click();
  await expect(opened).toHaveClass(/is-unread/);
  // Longer than the dwell: reading it on screen must not mark it read again.
  await page.waitForTimeout(1500);
  await expect(opened).toHaveClass(/is-unread/);
  await expect(page.locator('#reader-subject')).toContainText(subject);
});
