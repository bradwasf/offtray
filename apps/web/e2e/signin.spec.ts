import { expect, type Page, test } from '@playwright/test';
import {
  caretToStart,
  fakeUrl,
  list,
  openApp,
  openSettings,
  rowByText,
  storageSnapshot,
} from './helpers';

const title = (page: Page, name: string | RegExp) => page.getByRole('heading', { level: 1, name });

test('sign in with a pairing code from another device', async ({ page }) => {
  await page.goto(fakeUrl({ fake: { auth: 'signed-out' } }));
  await expect(title(page, 'Sign in')).toBeVisible();
  await expect(page).toHaveTitle('Sign in · Offtray');
  // On 127.0.0.1 no passkey is offered; the reason is given.
  await expect(page.getByRole('button', { name: 'Use a passkey' })).toHaveCount(0);
  await expect(
    page.getByText(/Passkeys work when you open this server at its registered HTTPS address/),
  ).toBeVisible();
  // A generic, editable device label.
  await expect(
    page.getByText(/This device will appear as (Chrome|Safari|Browser|Web browser)/),
  ).toBeVisible();
  await page.getByRole('button', { name: 'Rename' }).click();
  await page.getByLabel('Device name').fill('Kitchen tablet');
  await page.getByRole('button', { name: 'Done' }).click();

  const code = await page.evaluate(() => window.__FAKE_API__?.issuePairingCode() ?? '');
  await page.getByRole('button', { name: /Enter a pairing code/ }).click();
  await expect(title(page, 'Enter a pairing code')).toBeFocused();
  const field = page.getByLabel('Pairing code');
  await expect(field).toHaveAttribute('autocomplete', 'one-time-code');
  await field.fill(code.toLowerCase());
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await expect(list(page)).toBeVisible();

  const enroll = await page.evaluate(() =>
    window.__FAKE_API__?.calls.find((c) => c.route === 'enroll'),
  );
  expect(enroll?.body).toEqual({ code: code.replace(/-/g, ''), deviceName: 'Kitchen tablet' });
  expect(page.url()).not.toContain(code.replace(/-/g, ''));
  expect(JSON.stringify(await storageSnapshot(page))).not.toContain(code.replace(/-/g, ''));
});

test('recovery codes: single-use warning, and a used code is refused', async ({ page }) => {
  await page.goto(fakeUrl({ fake: { auth: 'signed-out' } }));
  await expect(title(page, 'Sign in')).toBeVisible();
  const code = await page.evaluate(() => window.__FAKE_API__?.recoveryCodes[0] ?? '');
  await page.getByRole('button', { name: /Use a recovery code/ }).click();
  await expect(page.getByText(/works only once/)).toBeVisible();
  await page.getByLabel('Recovery code').fill(code);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await expect(list(page)).toBeVisible();

  // The session ends elsewhere; the same code no longer works.
  await page.evaluate(() => window.__FAKE_API__?.endSession());
  await expect(title(page, 'Sign in')).toBeVisible();
  await expect(page.getByText('This device was signed out.')).toBeVisible();
  await page.getByRole('button', { name: /Use a recovery code/ }).click();
  const field = page.getByLabel('Recovery code');
  await field.fill(code);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await expect(page.getByText(/That recovery code didn’t work/)).toBeVisible();
  await expect(field).toHaveAttribute('aria-invalid', 'true');
});

test('too many wrong codes: calm lockout with a countdown, then it lifts', async ({ page }) => {
  await page.goto(fakeUrl({ fake: { auth: 'signed-out', lockout: 3 } }));
  await page.getByRole('button', { name: /Enter a pairing code/ }).click();
  const field = page.getByLabel('Pairing code');
  for (let i = 0; i < 5; i += 1) {
    await field.fill(`ZZZZ-ZZZZ-ZZZ${i}`);
    await page.getByRole('button', { name: 'Sign in', exact: true }).click();
    if (i < 4) await expect(page.getByText(/That pairing code didn’t work/)).toBeVisible();
  }
  const notice = page.getByTestId('lockout');
  await expect(notice).toBeVisible();
  await expect(notice).toContainText(/Too many attempts\. You can try again in 0:0[1-3]/);
  await expect(field).toBeDisabled();
  await expect(field).toHaveValue('');
  await expect(notice).toHaveCount(0, { timeout: 6000 });
  await expect(field).toBeEnabled();
});

test('passkey sign-in with a virtual authenticator', async ({ page, browserName, baseURL }) => {
  test.skip(browserName !== 'chromium', 'Virtual authenticators are a Chromium (CDP) feature');
  const cdp = await page.context().newCDPSession(page);
  await cdp.send('WebAuthn.enable');
  await cdp.send('WebAuthn.addVirtualAuthenticator', {
    options: {
      protocol: 'ctap2',
      transport: 'internal',
      hasResidentKey: true,
      hasUserVerification: true,
      isUserVerified: true,
      automaticPresenceSimulation: true,
    },
  });
  const origin = (baseURL ?? '').replace('127.0.0.1', 'localhost');
  await page.goto(fakeUrl({ fake: { passkeys: 0 } }, origin));
  await expect(list(page)).toBeVisible();
  const settings = await openSettings(page, 'Devices & security');
  await settings.getByRole('button', { name: 'Add a passkey' }).click();
  await settings.getByLabel('Passkey name').fill('This laptop');
  await settings.getByRole('button', { name: 'Add passkey' }).click();
  await expect(settings.getByText('This laptop', { exact: true })).toBeVisible();

  await page.evaluate(() => window.__FAKE_API__?.endSession());
  await expect(title(page, 'Sign in')).toBeVisible();
  await page.getByRole('button', { name: 'Use a passkey' }).click();
  await expect(list(page)).toBeVisible();
  const verify = await page.evaluate(() =>
    window.__FAKE_API__?.calls.find((c) => c.route === 'passkeyLoginVerify'),
  );
  expect((verify?.body as { credential: { type: string } }).credential.type).toBe('public-key');
});

test('session ended mid-compose: sign in again and the message comes back', async ({ page }) => {
  await openApp(page);
  await page.keyboard.press('c');
  const composer = page.getByTestId('composer');
  await composer.getByRole('combobox', { name: 'To' }).fill('noa@example.org');
  await composer.getByRole('combobox', { name: 'To' }).press('Enter');
  await composer.getByLabel('Subject').fill('Budget notes');
  const body = composer.getByRole('textbox', { name: 'Message' });
  await body.click();
  await caretToStart(body);
  await body.pressSequentially('First part. ');
  await expect(composer.getByRole('status')).toHaveText(/Saved/, { timeout: 5000 });
  await body.pressSequentially('Typed just before the session ended.');

  await page.evaluate(() => window.__FAKE_API__?.endSession());
  await expect(title(page, 'Sign in')).toBeVisible();
  await expect(
    page.getByText(
      /The message you were writing, including changes not yet saved, is kept in this window/,
    ),
  ).toBeVisible();
  // Nothing from the mailbox is left on screen.
  await expect(page.getByText('Q3 roadmap')).toHaveCount(0);

  const code = await page.evaluate(() => window.__FAKE_API__?.issuePairingCode() ?? '');
  await page.getByRole('button', { name: /Enter a pairing code/ }).click();
  await page.getByLabel('Pairing code').fill(code);
  await page.getByRole('button', { name: 'Sign in', exact: true }).click();
  await expect(list(page)).toBeVisible();
  const reopened = page.getByTestId('composer');
  await expect(reopened).toBeVisible();
  await expect(reopened.getByLabel('Subject')).toHaveValue('Budget notes');
  await expect(reopened.getByRole('textbox', { name: 'Message' })).toHaveValue(
    /First part\. Typed just before the session ended\./,
  );
  await expect(reopened.getByRole('status')).toHaveText(/Saved/, { timeout: 5000 });
});

test('a 401 from any request returns to sign-in', async ({ page }) => {
  await openApp(page);
  await page.evaluate(() => {
    const api = window.__FAKE_API__;
    if (api) api.db.signedOut = true;
  });
  await rowByText(page, /Lisbon trip/).click();
  await expect(title(page, 'Sign in')).toBeVisible();
});
