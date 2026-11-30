import { expect, test } from '@playwright/test';
import { fakeUrl, list, openApp, openSettings } from './helpers';

test('pair a second device from Settings (second browser context)', async ({ page, browser }) => {
  await openApp(page);
  const settings = await openSettings(page, 'Devices & security');
  await settings.getByRole('button', { name: 'Add a device' }).click();
  const panel = settings.getByTestId('pairing-code');
  await expect(panel).toBeVisible();
  await expect(panel.getByText(/Expires in \d:\d\d/)).toBeVisible();
  const label = (await panel.getByRole('paragraph').first().getAttribute('aria-label')) ?? '';
  const code = label.replace('Pairing code: ', '').replace(/ /g, '-');
  expect(code).toMatch(/^[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}$/);

  // The second device's sign-in is checked by the first device's server.
  const other = await browser.newContext();
  const second = await other.newPage();
  await second.exposeFunction('__fakePeerRedeem', (c: string, name: string) =>
    page.evaluate((a) => window.__FAKE_API__?.redeemPairing(a.c, a.name) ?? false, { c, name }),
  );
  await second.goto(fakeUrl({ fake: { auth: 'signed-out' } }));
  await second.getByRole('button', { name: /Enter a pairing code/ }).click();
  await second.getByLabel('Pairing code').fill(code);
  await second.getByRole('button', { name: 'Sign in', exact: true }).click();
  await expect(list(second)).toBeVisible();

  // The first device notices, and lists the new one.
  await expect(settings.getByText(/is now signed in/)).toBeVisible({ timeout: 8000 });
  await expect(settings.getByTestId('pairing-code')).toHaveCount(0);
  await expect(settings.getByRole('list').getByText(/ on /).last()).toBeVisible();
  await other.close();
});

test('pairing codes expire visibly', async ({ page }) => {
  await openApp(page, { fake: { pairing: 2 } });
  const settings = await openSettings(page, 'Devices & security');
  await settings.getByRole('button', { name: 'Add a device' }).click();
  await expect(settings.getByText('This code expired.')).toBeVisible({ timeout: 5000 });
  await expect(settings.getByRole('button', { name: 'Create a new code' })).toBeVisible();
});

test('the last passkey cannot be removed without recovery codes', async ({ page }) => {
  await openApp(page, { fake: { recovery: 0 } });
  const settings = await openSettings(page, 'Devices & security');
  await expect(settings.getByText('You haven’t created recovery codes yet.')).toBeVisible();
  await settings.getByRole('button', { name: /Remove passkey/ }).click();
  const guard = page.getByRole('dialog', { name: 'Create recovery codes first' });
  await expect(guard).toBeVisible();
  await guard.getByRole('button', { name: 'Create recovery codes' }).click();
  await expect(settings.getByTestId('recovery-codes')).toBeVisible();
  await settings.getByLabel('I saved these codes somewhere safe').check();
  await settings.getByRole('button', { name: 'Done' }).click();
  await expect(settings.getByText('10 codes left')).toBeVisible();
  // Now removal is allowed, with a confirmation that says what remains.
  await settings.getByRole('button', { name: /Remove passkey/ }).click();
  const confirm = page.getByRole('dialog', { name: /Remove the passkey/ });
  await expect(confirm).toContainText('one of your 10 recovery codes');
  await confirm.getByRole('button', { name: 'Remove passkey' }).click();
  await expect(settings.getByText('No passkeys yet.')).toBeVisible();
});

test('regenerating recovery codes asks first and shows the new set once', async ({ page }) => {
  await openApp(page);
  const settings = await openSettings(page, 'Devices & security');
  await expect(settings.getByText('8 codes left')).toBeVisible();
  await settings.getByRole('button', { name: 'Create new codes…' }).click();
  const confirm = page.getByRole('dialog', { name: 'Create new recovery codes?' });
  await expect(confirm).toContainText('stop working immediately');
  await confirm.getByRole('button', { name: 'Create new codes' }).click();
  await expect(settings.getByRole('list', { name: '10 recovery codes' })).toBeVisible();
  await settings.getByLabel('I saved these codes somewhere safe').check();
  await settings.getByRole('button', { name: 'Done' }).click();
  await expect(settings.getByTestId('recovery-codes')).toHaveCount(0);
  await expect(settings.getByText('10 codes left')).toBeVisible();
});

test('hosting: origins must be exact https, and changing the passkey domain warns', async ({
  page,
}) => {
  await openApp(page);
  const settings = await openSettings(page, 'Hosting');
  await expect(settings.getByText('127.0.0.1:4317', { exact: true })).toBeVisible();
  const add = settings.getByLabel('Add an address');
  for (const [bad, msg] of [
    ['mail.example.com', /Include https:\/\//],
    ['https://user:pw@mail.example.com', /user names and passwords/],
    ['https://localhost', /always allowed/],
  ] as const) {
    await add.fill(bad);
    await add.press('Enter');
    await expect(settings.getByText(msg)).toBeVisible();
  }
  await add.fill('https://offtray.tailnet-name.ts.net');
  await add.press('Enter');
  await add.fill('https://mail.example.com');
  await add.press('Enter');
  const rp = settings.getByLabel('Passkey domain (relying-party ID)');
  await expect(rp).toHaveValue('offtray.tailnet-name.ts.net');
  await expect(
    settings.getByText(/mail\.example\.com isn’t offtray\.tailnet-name\.ts\.net/),
  ).toBeVisible();
  await expect(settings.getByRole('button', { name: 'Save addresses' })).toBeDisabled();
  await settings.getByRole('button', { name: 'Remove https://mail.example.com' }).click();
  await settings.getByRole('button', { name: 'Save addresses' }).click();
  await expect(settings.getByRole('status').filter({ hasText: 'Saved' })).toBeVisible();

  // Changing the relying party now would orphan the existing passkey.
  await rp.fill('tailnet-name.ts.net');
  await expect(settings.getByText(/will invalidate your passkey/)).toBeVisible();
  await settings.getByRole('button', { name: 'Save addresses' }).click();
  const confirm = page.getByRole('dialog', { name: 'Change the passkey domain?' });
  await expect(confirm).toContainText('will stop working');
  await confirm.getByRole('button', { name: 'Cancel' }).click();
  expect(await page.evaluate(() => window.__FAKE_API__?.auth.host.relyingPartyId)).toBe(
    'offtray.tailnet-name.ts.net',
  );
});
