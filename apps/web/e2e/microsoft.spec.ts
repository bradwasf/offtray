import { expect, test } from '@playwright/test';
import { installShell, openApp, openSettings, shellMessages } from './helpers';

test('Microsoft with your own app registration: redirect URI, tenant, consent on click, account', async ({
  page,
}) => {
  await installShell(page);
  await openApp(page);
  const settings = await openSettings(page, 'Accounts');
  await settings.getByRole('button', { name: 'Add account' }).click();
  await settings.getByRole('button', { name: /Outlook\.com \/ Microsoft 365/ }).click();
  await expect(settings.getByText(/has no Microsoft app of its own/)).toBeVisible();
  await expect(settings.getByText(/never asks for your Microsoft password/)).toBeVisible();
  // The URI to register is shown before anything starts, without the port.
  await expect(settings.getByLabel('Redirect URI to register')).toHaveText(
    'http://127.0.0.1/api/v1/oauth/callback',
  );
  // No secret field: a public client.
  await expect(settings.getByLabel(/secret/i)).toHaveCount(0);

  const continueButton = settings.getByRole('button', { name: 'Continue' });
  await settings.getByLabel('Application (client) ID').fill('not-a-guid-value');
  await expect(continueButton).toBeDisabled();
  await settings.getByLabel('Application (client) ID').fill('00000000-0000-4000-8000-00000000c1d0');
  await settings.getByLabel('Supported account types').selectOption('tenant');
  await settings.getByLabel('Tenant ID or domain').fill('contoso');
  await expect(continueButton).toBeDisabled();
  await settings.getByLabel('Tenant ID or domain').fill('contoso.onmicrosoft.example');
  await continueButton.click();

  await expect(settings.getByLabel('Redirect URI to register')).toHaveText(
    'http://127.0.0.1/api/v1/oauth/callback',
  );
  // Nothing is opened until the owner clicks.
  expect(
    (await shellMessages(page)).filter((m) => (m as { type: string }).type === 'open_external'),
  ).toEqual([]);
  await settings.getByRole('button', { name: 'Open Microsoft sign-in' }).click();
  const opened = (await shellMessages(page)).find(
    (m) => (m as { type: string }).type === 'open_external',
  ) as { url: string } | undefined;
  expect(opened?.url).toMatch(
    /^https:\/\/login\.example\.com\/contoso\.onmicrosoft\.example\/oauth2\/v2\.0\/authorize\?/,
  );
  await expect(settings.getByText(/Waiting for Microsoft/)).toBeVisible();

  await expect(settings.getByText('sam.rivera@example.com')).toBeVisible({ timeout: 8000 });
  await settings.getByLabel('Name for this account').fill('Outlook (test)');
  await settings.getByRole('button', { name: 'Add account' }).click();
  await expect(settings.getByRole('textbox', { name: 'Account name' }).last()).toHaveValue(
    'Outlook (test)',
  );

  const calls = await page.evaluate(() => window.__FAKE_API__?.calls ?? []);
  expect(calls.find((c) => c.route === 'startOAuth')?.body).toEqual({
    provider: 'microsoft-graph',
    clientId: '00000000-0000-4000-8000-00000000c1d0',
    tenant: 'contoso.onmicrosoft.example',
  });
  expect(calls.find((c) => c.route === 'createAccount')?.body).toEqual({
    provider: 'microsoft-graph',
    authorizationId: expect.stringMatching(/^oau_/) as unknown as string,
    displayName: 'Outlook (test)',
  });
});

test('Microsoft: a denied consent mentions admin consent and can start over', async ({ page }) => {
  await installShell(page);
  await openApp(page);
  const settings = await openSettings(page, 'Accounts');
  await settings.getByRole('button', { name: 'Add account' }).click();
  await settings.getByRole('button', { name: /Outlook\.com \/ Microsoft 365/ }).click();
  await page.evaluate(() => window.__FAKE_API__?.setOAuthOutcome('denied'));
  await settings.getByLabel('Application (client) ID').fill('00000000-0000-4000-8000-00000000c1d0');
  await settings.getByRole('button', { name: 'Continue' }).click();
  await settings.getByRole('button', { name: 'Open Microsoft sign-in' }).click();
  const opened = (await shellMessages(page)).find(
    (m) => (m as { type: string }).type === 'open_external',
  ) as { url: string } | undefined;
  expect(opened?.url).toMatch(
    /^https:\/\/login\.example\.com\/consumers\/oauth2\/v2\.0\/authorize\?/,
  );
  await expect(settings.getByText(/an administrator may have to approve the app/)).toBeVisible({
    timeout: 8000,
  });
  await settings.getByRole('button', { name: 'Start again' }).click();
  await expect(settings.getByLabel('Application (client) ID')).toBeVisible();
});
