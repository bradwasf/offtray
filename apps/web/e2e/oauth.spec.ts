import { expect, test } from '@playwright/test';
import { installShell, openApp, openSettings, shellMessages } from './helpers';

test('Gmail with your own OAuth client: redirect URI, consent on click, polling, account', async ({
  page,
}) => {
  await installShell(page);
  await openApp(page);
  const settings = await openSettings(page, 'Accounts');
  await settings.getByRole('button', { name: 'Add account' }).click();
  await settings.getByRole('button', { name: /Gmail/ }).click();
  await expect(settings.getByText(/has no OAuth client of its own/)).toBeVisible();
  await settings.getByLabel('Client ID').fill('1234567890-test.apps.example.com');
  await settings.getByLabel('Client secret').fill('test-secret-value');
  await settings.getByRole('button', { name: 'Continue' }).click();

  await expect(settings.getByLabel('Redirect URI')).toHaveText(
    'http://127.0.0.1:4317/api/v1/oauth/callback',
  );
  // Nothing is opened until the owner clicks.
  expect(
    (await shellMessages(page)).filter((m) => (m as { type: string }).type === 'open_external'),
  ).toEqual([]);
  await settings.getByRole('button', { name: 'Open Google sign-in' }).click();
  const opened = (await shellMessages(page)).find(
    (m) => (m as { type: string }).type === 'open_external',
  ) as { url: string } | undefined;
  expect(opened?.url).toMatch(/^https:\/\/accounts\.example\.com\/o\/authorize\?/);
  await expect(settings.getByText(/Waiting for Google/)).toBeVisible();

  await expect(settings.getByText('sam.rivera@example.com')).toBeVisible({ timeout: 8000 });
  await settings.getByLabel('Name for this account').fill('Gmail (test)');
  await settings.getByRole('button', { name: 'Add account' }).click();
  await expect(settings.getByRole('textbox', { name: 'Account name' }).last()).toHaveValue(
    'Gmail (test)',
  );

  const start = await page.evaluate(() =>
    window.__FAKE_API__?.calls.find((c) => c.route === 'startOAuth'),
  );
  expect(start?.body).toEqual({
    provider: 'gmail',
    clientId: '1234567890-test.apps.example.com',
    clientSecret: 'test-secret-value',
  });
  const polls = await page.evaluate(
    () => window.__FAKE_API__?.calls.filter((c) => c.route === 'getOAuthAuthorization').length,
  );
  expect(polls).toBe(2);
});

test('Gmail: a denied consent explains and can start over; window.open is noopener', async ({
  page,
}) => {
  await page.addInitScript(() => {
    const opened: string[][] = [];
    (window as unknown as { __opened: string[][] }).__opened = opened;
    window.open = ((url: string, target: string, features: string) => {
      opened.push([String(url), target, features]);
      return null;
    }) as typeof window.open;
  });
  await openApp(page);
  const settings = await openSettings(page, 'Accounts');
  await settings.getByRole('button', { name: 'Add account' }).click();
  await settings.getByRole('button', { name: /Gmail/ }).click();
  await settings.getByLabel('Client ID').fill('deny-client-0000.apps.example.com');
  await settings.getByRole('button', { name: 'Continue' }).click();
  await settings.getByRole('button', { name: 'Open Google sign-in' }).click();
  const opened = await page.evaluate(
    () => (window as unknown as { __opened: string[][] }).__opened,
  );
  expect(opened[0]?.[1]).toBe('_blank');
  expect(opened[0]?.[2]).toBe('noopener,noreferrer');
  await expect(settings.getByText(/Access wasn’t granted/)).toBeVisible({ timeout: 8000 });
  await settings.getByRole('button', { name: 'Start again' }).click();
  await expect(settings.getByLabel('Client ID')).toBeVisible();
});

test('custom IMAP accepts a private CA and checks it is a certificate', async ({ page }) => {
  await openApp(page);
  const settings = await openSettings(page, 'Accounts');
  await settings.getByRole('button', { name: 'Add account' }).click();
  await settings.getByRole('button', { name: /Other IMAP/ }).click();
  await settings.getByLabel('Email address').fill('me@mail.example.net');
  await settings.getByLabel('Password').fill('app-pass-0000');
  await settings.getByLabel('IMAP host').fill('mail.example.net');
  await settings.getByLabel('SMTP host').fill('mail.example.net');
  await settings.getByText('Trust a private certificate authority (optional)').click();
  const pem = settings.getByLabel('CA certificate (PEM)');
  await pem.fill('-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----');
  await expect(settings.getByText(/Paste one or more PEM certificates/)).toBeVisible();
  await expect(settings.getByRole('button', { name: 'Test connection' })).toBeDisabled();
  await pem.fill('-----BEGIN CERTIFICATE-----\nMIIBfakefakefake\n-----END CERTIFICATE-----');
  await settings.getByRole('button', { name: 'Test connection' }).click();
  await expect(settings.getByText('Hybrid post-quantum key exchange').first()).toBeVisible();
  const test = await page.evaluate(() =>
    window.__FAKE_API__?.calls.find((c) => c.route === 'testAccount'),
  );
  expect((test?.body as { extraCaPem?: string }).extraCaPem).toContain('BEGIN CERTIFICATE');
});
