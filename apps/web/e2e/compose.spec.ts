import { expect, test } from '@playwright/test';
import { caretToStart, openApp, rowByText } from './helpers';

test('autosave, conflict that never overwrites silently, and Undo Send restoring the draft', async ({
  page,
}) => {
  await openApp(page, { undoSend: 5 });
  await page.keyboard.press('c');
  const composer = page.getByTestId('composer');
  await expect(composer).toBeVisible();
  const to = composer.getByRole('combobox', { name: 'To' });
  await expect(to).toBeFocused();
  await to.fill('noa@example.org, not-an-address');
  await to.press('Enter');
  await expect(composer.locator('.rchip.is-invalid')).toHaveCount(1);
  await composer.getByRole('button', { name: 'Remove not-an-address' }).click();
  await composer.getByLabel('Subject').fill('Plan for Thursday');
  const body = composer.getByRole('textbox', { name: 'Message' });
  await body.click();
  await caretToStart(body);
  await body.pressSequentially('Draft agenda below. ');
  await expect(composer.getByRole('status')).toHaveText(/Saved/, { timeout: 5000 });

  // Another device edits the same draft; our next save must not overwrite it.
  await page.evaluate(() => {
    const api = window.__FAKE_API__;
    const id = api?.latestDraftId();
    if (api && id) api.touchDraft(id);
  });
  await body.pressSequentially('More text. ');
  await expect(composer.getByText(/changed on another device/)).toBeVisible({ timeout: 5000 });
  await expect(composer.getByRole('status')).toHaveText(/Edited elsewhere/);
  // Our text is still there.
  await expect(body).toHaveValue(/More text\./);
  await composer.getByRole('button', { name: 'Keep mine' }).click();
  await expect(composer.getByRole('status')).toHaveText(/Saved/, { timeout: 5000 });
  await expect(composer.getByText(/changed on another device/)).toHaveCount(0);

  // A promised attachment that isn't there is caught before sending.
  await body.pressSequentially('I attached the notes.');
  await page.keyboard.press('ControlOrMeta+Enter');
  const warn = page.getByRole('dialog', { name: /without an attachment/ });
  await expect(warn).toBeVisible();
  await warn.getByRole('button', { name: 'Send anyway' }).click();

  const toast = page.getByTestId('toast').filter({ hasText: 'Sending' });
  await expect(toast).toBeVisible();
  await expect(composer).toHaveCount(0);
  await toast.getByRole('button', { name: /Undo/ }).click();
  const reopened = page.getByTestId('composer');
  await expect(reopened).toBeVisible();
  await expect(reopened.getByLabel('Subject')).toHaveValue('Plan for Thursday');
  await expect(reopened.getByRole('textbox', { name: 'Message' })).toHaveValue(
    /I attached the notes\./,
  );
});

test('reply prefills recipients, attachments upload, blank subject is confirmed', async ({
  page,
}) => {
  await openApp(page, { undoSend: 0 });
  await rowByText(page, /Lisbon trip/).click();
  await expect(page.locator('.message').last()).toBeVisible();
  await page.keyboard.press('r');
  const composer = page.getByTestId('composer');
  await expect(composer.locator('.rchip')).toContainText('Tomás Álvarez');
  await expect(composer.getByLabel('Subject')).toHaveValue('Re: Lisbon trip: apartment options');
  await composer.locator('input[type="file"]').setInputFiles({
    name: 'itinerary.txt',
    mimeType: 'text/plain',
    buffer: Buffer.from('fabricated'),
  });
  await expect(composer.getByText('itinerary.txt')).toBeVisible();
  await composer.getByLabel('Subject').fill('');
  await composer.getByRole('button', { name: /^Send/ }).click();
  const confirm = page.getByRole('dialog', { name: /without a subject/ });
  await expect(confirm).toBeVisible();
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  await expect(composer).toBeVisible();
  await composer.getByLabel('Subject').fill('Re: Lisbon');
  await composer.getByRole('button', { name: /^Send/ }).click();
  await expect(page.getByTestId('toast').filter({ hasText: 'Sent' })).toBeVisible();
});

test('a forward starts in To and keeps the address out of the quoted message', async ({ page }) => {
  await openApp(page);
  await rowByText(page, /Lisbon trip/).click();
  await page.getByRole('button', { name: 'Forward', exact: true }).click();
  const composer = page.getByTestId('composer');
  const to = composer.getByRole('combobox', { name: 'To' });
  await expect(to).toBeFocused();
  const body = composer.getByRole('textbox', { name: 'Message' });
  const original = await body.inputValue();
  // Type through the actual focus, without the test moving it for the user.
  await page.keyboard.type('colleague@example.org');
  await page.keyboard.press('Enter');
  await expect(
    composer.getByRole('button', { name: 'Remove colleague@example.org' }),
  ).toBeVisible();
  await expect(body).toHaveValue(original);
});

test('closing a composer with unsaved text keeps the draft', async ({ page }) => {
  await openApp(page);
  await page.keyboard.press('c');
  const composer = page.getByTestId('composer');
  await composer.getByLabel('Subject').fill('Keep me');
  await composer.getByRole('button', { name: /Close/ }).click();
  await expect(page.getByTestId('toast').filter({ hasText: 'Saved to Drafts' })).toBeVisible();
  const drafts = await page.evaluate(() =>
    [...(window.__FAKE_API__?.db.drafts.values() ?? [])].map((d) => d.subject),
  );
  expect(drafts).toContain('Keep me');
});

test('recipient suggestions come from the server, debounced and keyboard navigable', async ({
  page,
}) => {
  await openApp(page);
  await page.keyboard.press('c');
  const composer = page.getByTestId('composer');
  const to = composer.getByRole('combobox', { name: 'To' });
  await expect(to).toBeFocused();
  await to.pressSequentially('pri', { delay: 25 });
  const box = composer.getByRole('listbox', { name: 'To suggestions' });
  await expect(box.getByRole('option', { name: /Priya Raman/ })).toBeVisible();
  await expect(to).toHaveAttribute('aria-expanded', 'true');
  // Debounced: a few keystrokes, at most a couple of requests, and no typed text recorded.
  const suggestCalls = () =>
    page.evaluate(
      () => window.__FAKE_API__?.calls.filter((c) => c.route === 'suggestRecipients') ?? [],
    );
  await expect.poll(async () => (await suggestCalls()).length).toBeGreaterThanOrEqual(1);
  const calls = await suggestCalls();
  expect(calls.length).toBeLessThanOrEqual(2);
  expect(calls.every((c) => c.body === undefined)).toBe(true);
  await to.press('Enter');
  await expect(composer.locator('.rchip').filter({ hasText: 'Priya Raman' })).toBeVisible();
  await expect(to).toHaveValue('');

  // Arrow keys move through suggestions; Escape closes them before it closes the composer.
  await to.pressSequentially('example.org');
  await expect(box.getByRole('option').nth(1)).toBeVisible();
  await to.press('ArrowDown');
  await expect(box.getByRole('option').nth(1)).toHaveAttribute('aria-selected', 'true');
  await to.press('Escape');
  await expect(box).toHaveCount(0);
  await expect(composer).toBeVisible();
});

test('provider draft sync: saved, failing, conflict and deleted elsewhere are announced', async ({
  page,
}) => {
  await openApp(page);
  await page.keyboard.press('c');
  const composer = page.getByTestId('composer');
  const status = composer.getByTestId('save-state');
  await expect(status).toHaveAttribute('role', 'status');
  await expect(status).toHaveAttribute('aria-live', 'polite');
  const subject = composer.getByLabel('Subject');
  await subject.fill('Provider sync');
  await expect(status).toHaveText(/^Saved to /, { timeout: 5000 });
  const id = await page.evaluate(() => window.__FAKE_API__?.latestDraftId() ?? null);
  expect(id).not.toBeNull();

  // The provider fails: the text is safe here and the save is retried.
  await page.evaluate(() => window.__FAKE_API__?.providerDrafts('fail'));
  await subject.fill('Provider sync, second try');
  await expect(status).toHaveText('Couldn’t save to provider (retrying)', { timeout: 5000 });
  await page.evaluate(() => window.__FAKE_API__?.providerDrafts('recover'));
  await expect(status).toHaveText(/^Saved to /, { timeout: 5000 });

  // An edit in another mail app met ours: both versions are kept.
  await page.evaluate((d) => window.__FAKE_API__?.providerDrafts('conflict', d ?? ''), id);
  await expect(status).toHaveText('Conflict: kept both versions', { timeout: 5000 });

  // Deleted in another mail app while open: the text becomes a new draft.
  await page.evaluate((d) => window.__FAKE_API__?.providerDrafts('delete-elsewhere', d ?? ''), id);
  await subject.fill('Provider sync, kept');
  await expect(page.getByTestId('toast').filter({ hasText: 'removed elsewhere' })).toBeVisible({
    timeout: 5000,
  });
  await expect(subject).toHaveValue('Provider sync, kept');
  await expect(status).toHaveText(/^Saved to /, { timeout: 5000 });
  const latest = await page.evaluate(() => window.__FAKE_API__?.latestDraftId() ?? null);
  expect(latest).not.toBe(id);
});
