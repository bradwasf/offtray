import { expect, type Page, test } from '@playwright/test';
import { fakeUrl, hasPasskeyApi, list, storageSnapshot } from './helpers';

const title = (page: Page, name: string | RegExp) => page.getByRole('heading', { level: 1, name });

/** Chromium can run WebAuthn against a virtual authenticator; WebKit takes the no-passkey path. */
async function virtualAuthenticator(page: Page): Promise<void> {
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
}

test('first-run setup, end to end, on a headless server', async ({
  page,
  browserName,
  baseURL,
}) => {
  const withPasskey = browserName === 'chromium';
  // Passkeys need a host name; WebKit stays on 127.0.0.1 and gets the explanation instead.
  const origin = withPasskey ? (baseURL ?? '').replace('127.0.0.1', 'localhost') : (baseURL ?? '');
  if (withPasskey) await virtualAuthenticator(page);
  await page.goto(fakeUrl({ scenario: 'empty', fake: { auth: 'needs-owner' } }, origin));
  await expect(title(page, 'Claim this server')).toBeVisible();
  const setupCode = await page.evaluate(() => window.__FAKE_API__?.setupCode ?? '');
  await expect(page).toHaveTitle('Set up Offtray');

  /* 1. Claim */
  await expect(title(page, 'Claim this server')).toBeVisible();
  const rail = page.getByRole('navigation', { name: 'Setup steps' });
  await expect(rail.getByRole('button', { name: /Claim this server/ })).toHaveAttribute(
    'aria-current',
    'step',
  );
  await expect(
    page.getByText(
      /printed in the terminal where offtray-server is running\. When it runs as a service/,
    ),
  ).toBeVisible();
  const code = page.getByLabel('Setup code');
  await expect(code).toBeFocused();
  await code.fill('WRONG-CODE-123');
  await page.keyboard.press('Enter');
  await expect(page.getByText(/That setup code didn’t match/)).toBeVisible();
  // Lower case and without separators is the same code.
  await code.fill(setupCode.toLowerCase().replace(/-/g, ''));
  await expect(code).toHaveValue(setupCode.replace(/-/g, ''));
  await page.getByRole('button', { name: 'Claim server' }).click();

  /* 2. Secure */
  await expect(title(page, 'Secure your access')).toBeVisible();
  await expect(rail.getByRole('button', { name: /Claim this server/ })).toBeDisabled();
  if (withPasskey) {
    await page.getByLabel('Passkey name').fill('Work laptop');
    await page.getByRole('button', { name: 'Create passkey' }).click();
    await expect(page.getByText('“Work laptop” is ready.')).toBeVisible();
  } else {
    await expect(
      page.getByText(
        (await hasPasskeyApi(page))
          ? /Passkeys need a domain name/
          : /This window can’t create passkeys/,
      ),
    ).toBeVisible();
    await expect(page.getByText(/add a passkey later/i)).toBeVisible();
  }
  await page.getByRole('button', { name: 'Show my recovery codes' }).click();
  const codes = page.getByRole('list', { name: '10 recovery codes' });
  await expect(codes.getByRole('listitem')).toHaveCount(10);
  const first = (await codes.getByRole('listitem').first().textContent()) ?? '';
  expect(first).toMatch(/^[0-9A-Z]{5}-[0-9A-Z]{5}$/);
  await expect(page.getByRole('button', { name: 'Download as text' })).toBeVisible();
  const cont = page.getByRole('button', { name: 'Continue' });
  await expect(cont).toBeDisabled();
  await page.getByLabel('I saved these codes somewhere safe').check();
  await cont.click();

  /* 3. Remote access */
  await expect(title(page, 'Reach it from your other devices')).toBeVisible();
  // Recovery codes were shown once: going back shows only that they exist.
  await rail.getByRole('button', { name: /Secure your access/ }).click();
  await expect(title(page, 'Secure your access')).toBeVisible();
  await expect(page.getByTestId('recovery-codes')).toHaveCount(0);
  await expect(page.getByText(/They aren’t shown again/)).toBeVisible();
  await expect(page.getByText(first)).toHaveCount(0);
  await rail.getByRole('button', { name: /Other devices/ }).click();

  await expect(page.getByText('tailscale serve --bg http://127.0.0.1:4317')).toBeVisible();
  await expect(page.getByText(/Use Serve, not Funnel/)).toBeVisible();
  await expect(page.getByText(/Safari and choose Share → Add to Home Screen/)).toBeVisible();
  const add = page.getByLabel('Add an address');
  await add.fill('http://mail.example.com');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(page.getByText(/Only https:\/\/ addresses can be added/)).toBeVisible();
  await add.fill('https://mail.example.com/inbox');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(page.getByText(/without a path: https:\/\/mail\.example\.com/)).toBeVisible();
  await add.fill('https://mail.example.com');
  await page.getByRole('button', { name: 'Add', exact: true }).click();
  await expect(
    page
      .getByRole('list', { name: 'Addresses allowed to reach this server' })
      .getByText('https://mail.example.com'),
  ).toBeVisible();
  await expect(page.getByLabel('Passkey domain (relying-party ID)')).toHaveValue(
    'mail.example.com',
  );
  await page.getByRole('button', { name: 'Save addresses' }).click();
  await expect(page.getByRole('status').filter({ hasText: 'Saved' })).toBeVisible();
  expect(await page.evaluate(() => window.__FAKE_API__?.auth.host.origins)).toEqual([
    'https://mail.example.com',
  ]);
  await page.getByRole('button', { name: 'Continue' }).click();

  /* 4. Mail */
  await expect(title(page, 'Add your mail')).toBeVisible();
  await page.getByRole('button', { name: /Explore with demo data/ }).click();

  /* 5. Done */
  await expect(title(page, 'You’re all set')).toBeVisible();
  await page.getByRole('button', { name: 'Open inbox' }).click();
  await expect(list(page)).toBeVisible();

  // No code ever reached the URL or browser storage.
  expect(page.url()).not.toContain(setupCode.replace(/-/g, ''));
  const stored = JSON.stringify(await storageSnapshot(page));
  expect(stored).not.toContain(setupCode.replace(/-/g, ''));
  expect(stored).not.toContain(first);
  expect(Object.keys((await storageSnapshot(page)).session)).toEqual([]);
});

test('desktop host mode: no claim step, and securing access can be skipped', async ({ page }) => {
  await page.goto(fakeUrl({ scenario: 'empty', fake: { recovery: 0, passkeys: 0 } }));
  await expect(title(page, 'Secure your access')).toBeVisible();
  const rail = page.getByRole('navigation', { name: 'Setup steps' });
  await expect(rail.getByRole('button', { name: /Claim this server/ })).toHaveCount(0);
  await expect(rail.getByRole('listitem')).toHaveCount(4);
  await page.getByRole('button', { name: 'Skip for now' }).click();
  await expect(title(page, 'Reach it from your other devices')).toBeVisible();
  await page.getByRole('button', { name: 'Skip for now' }).click();
  await expect(title(page, 'Add your mail')).toBeVisible();
});

test('setup resumes where it stopped, from the server’s state', async ({ page }) => {
  // Claimed and secured, but no mail yet.
  await page.goto(fakeUrl({ scenario: 'empty', fake: { mode: 'headless' } }));
  await expect(title(page, 'Add your mail')).toBeVisible();
  const rail = page.getByRole('navigation', { name: 'Setup steps' });
  await expect(rail.getByRole('button', { name: /Claim this server \(done\)/ })).toBeVisible();
  await expect(rail.getByRole('button', { name: /Secure your access \(done\)/ })).toBeVisible();
  // Headless without recovery codes: the flow insists on them before anything else.
  await page.goto(fakeUrl({ scenario: 'empty', fake: { mode: 'headless', recovery: 0 } }));
  await expect(title(page, 'Secure your access')).toBeVisible();
  await expect(rail.getByRole('button', { name: /Add your mail/ })).toBeDisabled();
});

test('claiming: lockout after repeated wrong codes, with a countdown', async ({ page }) => {
  await page.goto(fakeUrl({ scenario: 'empty', fake: { auth: 'needs-owner', lockout: 3 } }));
  const code = page.getByLabel('Setup code');
  for (let i = 0; i < 5; i += 1) {
    await code.fill(`WRONG-${i}-AAAA`);
    await page.getByRole('button', { name: 'Claim server' }).click();
    if (i < 4) await expect(page.getByText(/didn’t match/)).toBeVisible();
  }
  const notice = page.getByTestId('lockout');
  await expect(notice).toContainText(/try again in 0:0[1-3]/);
  await expect(code).toBeDisabled();
  await expect(code).toHaveValue('');
  await expect(notice).toHaveCount(0, { timeout: 6000 });
  await expect(code).toBeEnabled();
});
