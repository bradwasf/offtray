import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test } from '@playwright/test';
import { list, openApp, openSettings, rowByText } from './helpers';

/** App-only folders and routing rules (ADR 0025) against the fake API. */

const folderNav = (page: Page) =>
  page.getByRole('navigation', { name: 'Mailboxes' }).getByRole('list', { name: 'Folders' });

async function axe(page: Page, label: string) {
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    .exclude('[data-testid="mail-frame"]')
    .analyze();
  expect(
    results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join(' | ')}`),
    label,
  ).toEqual([]);
}

test('create a folder, move a conversation into it, it leaves the Inbox, Undo brings it back', async ({
  page,
}) => {
  await openApp(page);
  await page.getByRole('button', { name: 'New folder' }).click();
  const dialog = page.getByRole('dialog', { name: 'New folder' });
  await expect(dialog).toContainText('Other mail apps don’t see them');
  await dialog.getByLabel('Name').fill('Clients');
  await dialog.getByRole('switch', { name: 'Hide from Inbox' }).click();
  await expect(dialog).toContainText('mail stays in your provider’s inbox');
  await axe(page, 'new folder dialog');
  await dialog.getByRole('button', { name: 'Create folder' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(folderNav(page).getByRole('button', { name: /^Clients/ })).toBeVisible();

  const row = rowByText(page, /Interview loop/);
  await row.click();
  await expect(page.locator('#reader-subject')).toHaveText(/Interview loop/);
  await page.keyboard.press('Shift+V');
  const picker = page.getByRole('dialog', { name: 'Move to folder' });
  await expect(picker.getByRole('option', { name: /Clients/ })).toBeVisible();
  await page.keyboard.type('Cli');
  await page.keyboard.press('Enter');
  await expect(picker).toHaveCount(0);

  // The folder hides its conversations from the Inbox.
  await expect(row).toHaveCount(0);
  const toast = page.getByTestId('toast').filter({ hasText: 'Moved to Clients' });
  await expect(toast).toBeVisible();
  await toast.getByRole('button', { name: /Undo/ }).click();
  await expect(rowByText(page, /Interview loop/)).toHaveCount(1);

  // Move it again from the row's context menu, and find it in the folder view.
  await rowByText(page, /Interview loop/).click({ button: 'right' });
  await page.getByRole('menuitem', { name: /Move to folder/ }).click();
  await page
    .getByRole('dialog', { name: 'Move to folder' })
    .getByRole('option', { name: /Clients/ })
    .click();
  await expect(rowByText(page, /Interview loop/)).toHaveCount(0);
  await folderNav(page)
    .getByRole('button', { name: /^Clients/ })
    .click();
  await expect(page.getByRole('heading', { name: /Clients/ })).toContainText('Hidden from Inbox');
  await expect(rowByText(page, /Interview loop/)).toHaveCount(1);
});

test('a folder that does not skip the Inbox is an extra view only', async ({ page }) => {
  await openApp(page);
  // Seeded: "Boarding pass" is in Travel, which keeps its mail in the Inbox.
  await expect(rowByText(page, /Boarding pass/)).toHaveCount(1);
  await folderNav(page)
    .getByRole('button', { name: /^Travel/ })
    .click();
  await expect(rowByText(page, /Boarding pass/)).toHaveCount(1);
  await expect(list(page).getByRole('option')).toHaveCount(1);
  // Seeded: "Your order has shipped" is in Receipts, which skips the Inbox.
  await page
    .getByRole('button', { name: /^Inbox/ })
    .first()
    .click();
  await expect(rowByText(page, /Lisbon trip/)).toHaveCount(1);
  await expect(rowByText(page, /order has shipped/)).toHaveCount(0);
});

test('add a sender rule from the reader; existing mail from that sender moves', async ({
  page,
}) => {
  await openApp(page);
  await rowByText(page, /Q3 roadmap/).click();
  await expect(page.locator('#reader-subject')).toHaveText(/Q3 roadmap/);
  await page.getByRole('button', { name: 'Message actions' }).last().click();
  await page
    .getByRole('menuitem', { name: 'Always move mail from maya.chen@work.example.org to…' })
    .click();
  const dialog = page.getByRole('dialog', { name: 'Always move mail from this sender' });
  // The real address is shown next to the (untrusted) display name.
  await expect(dialog).toContainText('Maya Chen');
  await expect(dialog).toContainText('maya.chen@work.example.org');
  await dialog.getByLabel('Folder').selectOption({ label: 'Receipts' });
  await expect(dialog.getByRole('checkbox', { name: /already in the Inbox/ })).toBeChecked();
  await axe(page, 'routing rule dialog');
  await dialog.getByRole('button', { name: 'Create rule' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(
    page
      .getByTestId('toast')
      .filter({ hasText: 'From maya.chen@work.example.org now goes to Receipts' }),
  ).toBeVisible();
  // Receipts skips the Inbox: the conversation leaves it.
  await expect(rowByText(page, /Q3 roadmap/)).toHaveCount(0);
  await folderNav(page)
    .getByRole('button', { name: /^Receipts/ })
    .click();
  await expect(rowByText(page, /Q3 roadmap/)).toHaveCount(1);

  // The rule is listed in Settings › Folders.
  const settings = await openSettings(page, 'Folders');
  await expect(settings.getByRole('list', { name: 'Rules of Receipts' })).toContainText(
    'From maya.chen@work.example.org',
  );
  await expect(settings).toContainText('Other mail apps don’t see them');
  await axe(page, 'settings folders');
});

test('a detected topic shows as a chip that offers a topic rule', async ({ page }) => {
  await openApp(page);
  await rowByText(page, /Issue 142/).click();
  await page.getByRole('button', { name: /^Newsletter: detected/ }).click();
  await page.getByRole('menuitem', { name: /Move all newsletters to…/ }).click();
  const dialog = page.getByRole('dialog', { name: 'Move all newsletters' });
  await expect(dialog).toContainText('from their headers');
  await expect(dialog.getByRole('radio', { name: /Only Personal/ })).toBeChecked();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toHaveCount(0);
});

test('deleting a folder returns its conversations to the Inbox and deletes nothing', async ({
  page,
}) => {
  await openApp(page);
  await expect(rowByText(page, /order has shipped/)).toHaveCount(0);
  await folderNav(page)
    .getByRole('button', { name: /^Receipts/ })
    .click();
  await expect(rowByText(page, /order has shipped/)).toHaveCount(1);
  await page.getByRole('button', { name: 'Folder options' }).click();
  await page.getByRole('menuitem', { name: 'Delete folder…' }).click();
  const confirm = page.getByRole('dialog', { name: 'Delete “Receipts”?' });
  await expect(confirm).toContainText(/returns? to the Inbox/);
  await expect(confirm).toContainText('No mail is deleted or moved at your provider');
  await confirm.getByRole('button', { name: 'Delete folder' }).click();
  await expect(page.getByRole('heading', { name: /^Inbox/ })).toBeVisible();
  await expect(folderNav(page).getByRole('button', { name: /^Receipts/ })).toHaveCount(0);
  await expect(rowByText(page, /order has shipped/)).toHaveCount(1);
});

test('editing a folder: rename and turn Hide from Inbox off', async ({ page }) => {
  await openApp(page);
  await folderNav(page)
    .getByRole('button', { name: /^Receipts/ })
    .click();
  await page.getByRole('button', { name: 'Folder options' }).click();
  await page.getByRole('menuitem', { name: 'Edit folder…' }).click();
  const dialog = page.getByRole('dialog', { name: 'Edit folder' });
  await dialog.getByLabel('Name').fill('travel');
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(dialog).toContainText('A folder with that name already exists.');
  await dialog.getByLabel('Name').fill('Orders');
  await dialog.getByRole('switch', { name: 'Hide from Inbox' }).click();
  await dialog.getByRole('button', { name: 'Save' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(folderNav(page).getByRole('button', { name: /^Orders/ })).toBeVisible();
  await page
    .getByRole('button', { name: /^Inbox/ })
    .first()
    .click();
  await expect(rowByText(page, /order has shipped/)).toHaveCount(1);
});
