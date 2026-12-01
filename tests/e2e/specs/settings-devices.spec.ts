import type { Page } from '@playwright/test';
import { conversationList, expect, secondDevice, test } from '../support/fixtures';

async function openSettings(page: Page, section: string) {
  await page.getByRole('button', { name: 'Settings', exact: true }).click();
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings).toBeVisible();
  await settings
    .getByRole('navigation', { name: 'Settings sections' })
    .getByRole('button', { name: section })
    .click();
  return settings;
}

/** Signs a page in with a code through the sign-in screen. */
async function signInWithCode(page: Page, method: 'pairing' | 'recovery', code: string) {
  await expect(page.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
  await page
    .getByRole('button', {
      name: method === 'pairing' ? /Enter a pairing code/ : /Use a recovery code/,
    })
    .click();
  await page.getByRole('textbox').first().fill(code);
  await page.getByRole('button', { name: /^Sign in/ }).click();
}

test.describe('settings and devices against the real server', () => {
  test('preferences persist: theme, density, undo-send seconds', async ({ app, owner }) => {
    const s = await openSettings(app, 'Appearance');
    await s
      .getByRole('radiogroup', { name: 'Theme' })
      .getByRole('radio', { name: /Light/ })
      .click();
    await s
      .getByRole('radiogroup', { name: 'Density' })
      .getByRole('radio', { name: 'Compact' })
      .click();
    await s
      .getByRole('navigation', { name: 'Settings sections' })
      .getByRole('button', { name: 'Behaviour' })
      .click();
    await s.getByRole('combobox', { name: 'Undo Send window' }).selectOption('30');
    await expect
      .poll(async () => {
        const p = await owner.api.call('getPreferences');
        return [p.theme, p.density, p.undoSendSeconds];
      })
      .toEqual(['light', 'compact', 30]);
    await app.reload();
    await expect(conversationList(app)).toBeVisible();
    await expect(app.locator('html')).toHaveAttribute('data-theme', 'light');
    const s2 = await openSettings(app, 'Behaviour');
    await expect(s2.getByRole('combobox', { name: 'Undo Send window' })).toHaveValue('30');
  });

  test('pairing: a second device signs in, is listed, is revoked and lands on sign-in', async ({
    app,
    owner,
    context,
    server,
  }) => {
    const s = await openSettings(app, 'Devices & security');
    await s.getByRole('button', { name: 'Add a device' }).click();
    const codeText = await s
      .getByTestId('pairing-code')
      .locator('.pairing__code')
      .getAttribute('aria-label');
    const code = (codeText ?? '').replace('Pairing code: ', '').replace(/ /g, '-');
    expect(code).toMatch(/^[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}$/);

    const other = await secondDevice(context, server);
    try {
      await other.page.goto(server.origin);
      await signInWithCode(other.page, 'pairing', code);
      await expect(conversationList(other.page)).toBeVisible();
      // The owner's device sees it signed in.
      await expect(s.getByText('is now signed in')).toBeVisible({ timeout: 10_000 });
      const devices = (await owner.api.call('listDevices')).items;
      expect(devices).toHaveLength(2);
      const second = devices.find((d) => !d.current);
      if (!second) throw new Error('no second device');
      // Revoke it: the second device lands on sign-in with the session-ended notice.
      await s
        .getByRole('listitem')
        .filter({ hasText: second.deviceName })
        .getByRole('button', { name: 'Sign out' })
        .click();
      await app.getByRole('dialog').getByRole('button', { name: 'Sign out' }).click();
      await expect(other.page.getByText('This device was signed out.')).toBeVisible({
        timeout: 15_000,
      });
      await expect(other.page.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
      expect((await owner.api.call('listDevices')).items).toHaveLength(1);
    } finally {
      await other.context.close();
    }
  });

  test('cancelled pairing codes stop working', async ({ owner, context, server }) => {
    const { code } = await owner.api.call('createPairingCode');
    await owner.api.call('cancelPairingCodes');
    const other = await secondDevice(context, server);
    try {
      const r = await other.api.raw('enroll', { body: { code, deviceName: 'Too late' } });
      expect(r.status()).toBe(401);
    } finally {
      await other.context.close();
    }
  });

  test('recovery codes regenerate (recent sign-in) and old ones stop working', async ({
    app,
    owner,
    context,
    server,
  }) => {
    const old = owner.recoveryCodes[0] ?? '';
    const s = await openSettings(app, 'Devices & security');
    await s.getByRole('button', { name: 'Create new codes…' }).click();
    await app
      .getByRole('dialog', { name: 'Create new recovery codes?' })
      .getByRole('button', { name: 'Create new codes' })
      .click();
    await expect(app.getByRole('list', { name: '10 recovery codes' })).toBeVisible();
    const other = await secondDevice(context, server);
    try {
      expect(
        (
          await other.api.raw('recoverySignIn', { body: { code: old, deviceName: 'Old' } })
        ).status(),
      ).toBe(401);
    } finally {
      await other.context.close();
    }
  });

  test('hosting: invalid origins are refused, a valid https origin is saved', async ({
    app,
    owner,
  }) => {
    const s = await openSettings(app, 'Hosting');
    const add = s.getByRole('textbox', { name: 'Add an address' });
    for (const bad of [
      'http://mail.example.test',
      'https://127.0.0.1',
      'https://mail.example.test/path',
    ]) {
      await add.fill(bad);
      await s.getByRole('button', { name: 'Add', exact: true }).click();
      await expect(s.getByRole('list', { name: /address/i }).getByText(bad)).toHaveCount(0);
    }
    // The server refuses them too.
    const r = await owner.api.raw('updateHostConfig', {
      body: { origins: ['http://mail.example.test'], relyingPartyId: null },
    });
    expect(r.status()).toBe(400);
    await add.fill('https://mail.example.test');
    await s.getByRole('button', { name: 'Add', exact: true }).click();
    await s.getByRole('textbox', { name: /Passkey domain/ }).fill('mail.example.test');
    await s.getByRole('button', { name: 'Save addresses' }).click();
    await expect(s.getByRole('status').filter({ hasText: 'Saved' })).toBeVisible();
    const host = await owner.api.call('getHostConfig');
    expect(host.origins).toEqual(['https://mail.example.test']);
    expect(host.relyingPartyId).toBe('mail.example.test');
  });
});

test.describe('signing out and back in', () => {
  test('sign out, then sign in with a console pairing code from setup-code', async ({
    app,
    server,
    owner,
  }) => {
    void owner;
    const s = await openSettings(app, 'Devices & security');
    await s
      .getByRole('listitem')
      .filter({ hasText: 'This device' })
      .getByRole('button', { name: 'Sign out' })
      .click();
    await app.getByRole('dialog').getByRole('button', { name: 'Sign out' }).click();
    await expect(app.getByRole('heading', { level: 1, name: 'Sign in' })).toBeVisible();
    // The session token left the browser with the session.
    expect(await app.evaluate(() => localStorage.getItem('offtray.session.v1'))).toBeNull();
    const code = await server.consoleCode();
    await signInWithCode(app, 'pairing', code);
    await expect(conversationList(app)).toBeVisible();
  });

  test('sign in with a recovery code; a used one is refused', async ({
    page,
    net,
    server,
    owner,
  }) => {
    void net;
    await page.goto(server.origin);
    const code = owner.recoveryCodes[1] ?? '';
    await signInWithCode(page, 'recovery', code.toLowerCase());
    await expect(conversationList(page)).toBeVisible();
    // Same browser context: signing in replaced the API's session (fixation
    // defence), so read through the page's new session.
    await owner.api.adoptFromPage(page);
    expect((await owner.api.call('getRecoveryStatus')).remaining).toBe(9);
    const again = await owner.api.raw('recoverySignIn', { body: { code, deviceName: 'Again' } });
    expect(again.status()).toBe(401);
  });

  test('repeated wrong codes: the countdown follows the rate limit (429)', async ({
    page,
    net,
    server,
    owner,
  }) => {
    void net;
    const good = (await owner.api.call('createPairingCode')).code;
    await page.goto(server.origin);
    await page.getByRole('button', { name: /Enter a pairing code/ }).click();
    const field = page.getByRole('textbox').first();
    for (let i = 0; i < 8; i++) {
      if (await page.getByTestId('lockout').isVisible()) break;
      await field.fill(`ZZZZ-ZZZZ-ZZ${String(i).padStart(2, '0')}`);
      await page.getByRole('button', { name: /^Sign in/ }).click();
      await page.waitForTimeout(150);
    }
    await expect(page.getByTestId('lockout')).toBeVisible();
    await expect(page.getByTestId('lockout')).toContainText(/try again in/i);
    // F-06: the countdown comes from the server's 429 alone; that guesses
    // never burn the pairing code is proved at the server level
    // (`tests/auth_flows.rs`), since this client's bucket is now empty.
    const codes = await owner.api.call('listDevices');
    expect(codes.items.length).toBe(1);
    void good;
  });
});
