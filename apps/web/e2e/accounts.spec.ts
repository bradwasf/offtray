import { expect, type Locator, type Page, test } from '@playwright/test';
import { openApp } from './helpers';

async function openAddAccount(page: Page): Promise<Locator> {
  await openApp(page);
  await page.keyboard.press('ControlOrMeta+,');
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('button', { name: 'Accounts' }).click();
  await settings.getByRole('button', { name: 'Add account' }).click();
  return settings;
}

test('account setup lists available services without engineering labels', async ({ page }) => {
  const settings = await openAddAccount(page);
  await expect(settings.getByRole('button', { name: 'iCloud Mail', exact: true })).toBeEnabled();
  await expect(settings.getByRole('button', { name: /Sample OAuth provider/ })).toBeDisabled();
  await expect(settings.locator('.provider-list')).not.toContainText(/tested|implemented|planned/i);
});

/** The auth object of the last connection test the fake received. */
async function lastTestAuth(page: Page): Promise<Record<string, unknown>> {
  return page.evaluate(() => {
    const calls = window.__FAKE_API__?.calls ?? [];
    const last = calls.filter((c) => c.route === 'testAccount').at(-1);
    const auth = { ...(last?.body as { auth: Record<string, unknown> }).auth };
    delete auth.password;
    return auth;
  });
}

test('iCloud: only address and app password; user names derived, full address tried once', async ({
  page,
}) => {
  const settings = await openAddAccount(page);
  await settings.getByRole('button', { name: /iCloud Mail/ }).click();
  // No generic user-name field: the names are derived from the address.
  await expect(settings.getByLabel('Username', { exact: true })).toHaveCount(0);
  await settings.getByLabel('Email address').fill('full-only@example.com');
  const derived = settings.getByTestId('derived-names');
  await expect(derived).toContainText('Signs in to incoming mail as full-only');
  await expect(derived).toContainText('or full-only@example.com, tried once');
  await expect(derived).toContainText('sends as full-only@example.com');
  await settings.getByLabel('App password').fill('app-pass-0000');
  await settings.getByRole('button', { name: 'Test connection' }).click();
  await expect(
    settings.getByText('Signed in with your full email address as the user name'),
  ).toBeVisible();
  expect(await lastTestAuth(page)).toEqual({
    type: 'password',
    username: 'full-only',
    smtpUsername: 'full-only@example.com',
    imapUsernameFallback: 'full-only@example.com',
  });

  // A user name typed under Advanced is used exactly, with no second attempt.
  await settings.getByText('Advanced: user names').click();
  await settings.getByLabel('Incoming mail (IMAP) user name').fill('full-only');
  await expect(derived).not.toContainText('tried once');
  await settings.getByRole('button', { name: 'Test again' }).click();
  await expect(settings.getByRole('alert')).toContainText(
    'The incoming mail (IMAP) server didn’t accept the user name and password.',
  );
  expect(await lastTestAuth(page)).toEqual({
    type: 'password',
    username: 'full-only',
    smtpUsername: 'full-only@example.com',
  });

  // Back to the derived names, then add the account.
  await settings.getByLabel('Incoming mail (IMAP) user name').fill('');
  await settings.getByRole('button', { name: 'Test again' }).click();
  await settings.getByRole('button', { name: 'Add account', exact: true }).click();
  await expect(settings.getByRole('textbox', { name: 'Account name' }).last()).toHaveValue(
    'full-only@example.com',
  );
});

test('custom server: optional different user name for sending; failed step in plain language', async ({
  page,
}) => {
  const settings = await openAddAccount(page);
  await settings.getByRole('button', { name: /Other IMAP \/ SMTP server/ }).click();
  await settings.getByLabel('Email address').fill('sam@example.com');
  await settings.getByLabel('Username', { exact: true }).fill('sam');
  await expect(settings.getByLabel('User name for sending (SMTP)')).toHaveCount(0);
  await settings.getByLabel('Use a different user name for sending').check();
  await settings.getByLabel('User name for sending (SMTP)').fill('sam-sender');
  await settings.getByLabel('Password').fill('smtp-wrong');
  await settings.getByLabel('IMAP host').fill('imap.example.com');
  await settings.getByLabel('SMTP host').fill('smtp.example.com');
  await settings.getByRole('button', { name: 'Test connection' }).click();
  await expect(settings.getByRole('alert')).toContainText(
    'The outgoing mail (SMTP) server didn’t accept the user name and password.',
  );
  expect(await lastTestAuth(page)).toEqual({
    type: 'password',
    username: 'sam',
    smtpUsername: 'sam-sender',
  });

  // Unticked: SMTP uses the one user name again.
  await settings.getByLabel('Use a different user name for sending').uncheck();
  await settings.getByLabel('Password').fill('app-pass-0000');
  await settings.getByRole('button', { name: 'Test again' }).click();
  await expect(settings.getByRole('button', { name: 'Add account', exact: true })).toBeVisible();
  expect(await lastTestAuth(page)).toEqual({ type: 'password', username: 'sam' });
});
