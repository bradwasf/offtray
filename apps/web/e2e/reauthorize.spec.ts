import { expect, type Page, test } from '@playwright/test';
import { installShell, openApp } from './helpers';

const reauthCalls = (page: Page) =>
  page.evaluate(
    () => window.__FAKE_API__?.calls.filter((c) => c.route === 'reauthorizeAccount') ?? [],
  );

test('IMAP: the sidebar leads to Re-authorise, a new app password keeps the account', async ({
  page,
}) => {
  await openApp(page, { fake: { authRequired: 'personal' } });
  const heldBefore = await page.evaluate(
    () => window.__FAKE_API__?.db.convs.filter((c) => c.accountId === 'acc_personal').length,
  );

  // Only the refused account offers it.
  await expect(page.getByRole('button', { name: /^Re-authorise / })).toHaveCount(1);
  await page.getByRole('button', { name: 'Re-authorise Personal' }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings.getByRole('heading', { name: 'Re-authorise Personal' })).toBeVisible();
  await expect(settings.getByTestId('reauth-lead')).toContainText('new app password');

  // This device's sign-in is old: the server asks for a fresh one first.
  await page.evaluate(() => {
    const db = window.__FAKE_API__?.db;
    if (db) db.signInStale = true;
  });
  await settings.getByLabel('App password').fill('synthetic-renewed-pass');
  await settings.getByRole('button', { name: 'Re-authorise', exact: true }).click();
  const again = page.getByRole('dialog', { name: 'Sign in again to continue' });
  await expect(again).toBeVisible();
  await again.getByRole('button', { name: 'Cancel' }).click();
  await page.evaluate(() => {
    const db = window.__FAKE_API__?.db;
    if (db) db.signInStale = false;
  });

  // A refused password is explained and changes nothing.
  await settings.getByLabel('App password').fill('synthetic-wrong-pass');
  await settings.getByRole('button', { name: 'Re-authorise', exact: true }).click();
  await expect(settings.getByRole('alert')).toContainText('refused');
  expect(
    await page.evaluate(
      () => window.__FAKE_API__?.db.accounts.find((a) => a.id === 'acc_personal')?.sync.phase,
    ),
  ).toBe('auth_required');

  await settings.getByLabel('App password').fill('synthetic-renewed-pass');
  await settings.getByRole('button', { name: 'Re-authorise', exact: true }).click();
  await expect(settings.getByRole('heading', { name: 'Accounts' })).toBeVisible();
  await expect(page.getByText('Personal is signed in again. Sync is resuming.')).toBeVisible();
  await expect(settings.getByText(/needs a new sign-in/)).toHaveCount(0);
  const calls = await reauthCalls(page);
  expect(calls.at(-1)?.body).toEqual({ provider: 'imap-smtp', password: 'synthetic-renewed-pass' });
  // The password is never kept in browser storage.
  const stored = await page.evaluate(() => JSON.stringify({ ...localStorage, ...sessionStorage }));
  expect(stored).not.toContain('synthetic-renewed-pass');
  expect(
    await page.evaluate(
      () => window.__FAKE_API__?.db.convs.filter((c) => c.accountId === 'acc_personal').length,
    ),
  ).toBe(heldBefore);
});

test('Gmail: signing in to another mailbox is refused, the account’s own one renews it', async ({
  page,
}) => {
  await installShell(page);
  await openApp(page, { fake: { authRequired: 'work', oauthPolls: 1 } });
  await page.keyboard.press('ControlOrMeta+,');
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('navigation').getByRole('button', { name: 'Accounts' }).click();
  await expect(settings.getByText(/needs a new sign-in before it can sync/)).toBeVisible();
  await settings.getByRole('button', { name: 'Re-authorise Work' }).click();
  await expect(settings.getByRole('heading', { name: 'Re-authorise Work' })).toBeVisible();

  const signIn = async () => {
    await settings.getByLabel('Client ID').fill('1234567890-test.apps.example.com');
    await settings.getByRole('button', { name: 'Continue' }).click();
    await settings.getByRole('button', { name: 'Open Google sign-in' }).click();
  };

  // The default fake grant is for another mailbox.
  await signIn();
  await expect(settings.getByRole('alert')).toContainText(
    'You signed in as sam.rivera@example.com',
    {
      timeout: 8000,
    },
  );
  expect(await reauthCalls(page)).toEqual([]);
  await settings.getByRole('button', { name: 'Start again' }).click();

  await page.evaluate(() => {
    const auth = window.__FAKE_API__?.auth;
    if (auth) auth.oauthEmail = 'alex.rivera@work.example.org';
  });
  await signIn();
  await settings
    .getByRole('button', { name: 'Re-authorise', exact: true })
    .click({ timeout: 8000 });
  await expect(settings.getByRole('heading', { name: 'Accounts' })).toBeVisible();
  await expect(settings.getByText(/needs a new sign-in/)).toHaveCount(0);
  const calls = await reauthCalls(page);
  expect(calls).toHaveLength(1);
  expect((calls[0]?.body as { provider: string }).provider).toBe('gmail');
});
