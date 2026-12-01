import { Api } from '../support/api';
import { conversationList, expect, secondDevice, test } from '../support/fixtures';
import { hasPasskeyApi, NO_PASSKEY_API_TEXT } from '../support/ui';

test.describe('first run against the real server', () => {
  test('unreachable, setup, claim, recovery codes, add mail, inbox', async ({
    page,
    net,
    server,
    context,
  }) => {
    void net;
    // The server is up but its API does not answer: the unreachable screen.
    await page.route('**/api/v1/meta', (r) => r.abort('connectionrefused'));
    await page.goto(server.origin);
    await expect(page.getByRole('heading', { name: /can.t reach/i })).toBeVisible();
    await page.unroute('**/api/v1/meta');
    await page.getByRole('button', { name: /try again|retry/i }).click();

    // Setup: claim with the code the server printed on its console.
    await expect(page.getByRole('heading', { name: 'Claim this server' })).toBeVisible();
    expect(server.setupCode).toMatch(/^[0-9A-Z]{4}(-[0-9A-Z]{4}){4}$/);
    await page.getByLabel('Setup code').fill(server.setupCode ?? '');
    await page.getByRole('button', { name: 'Claim server' }).click();

    // Loopback HTTP at an IP address: passkeys are unavailable and explained.
    await expect(page.getByRole('heading', { name: 'Secure your access' })).toBeVisible();
    await expect(
      page.getByText(
        (await hasPasskeyApi(page)) ? 'Passkeys need a domain name' : NO_PASSKEY_API_TEXT,
      ),
    ).toBeVisible();
    await expect(page.getByRole('button', { name: 'Create passkey' })).toHaveCount(0);

    // Recovery codes are required before anything else, shown once.
    const steps = page.getByRole('navigation', { name: 'Setup steps' });
    await expect(steps.getByRole('button', { name: /Add your mail/ })).toBeDisabled();
    await page.getByRole('button', { name: 'Show my recovery codes' }).click();
    const list = page.getByRole('list', { name: '10 recovery codes' });
    await expect(list.getByRole('listitem')).toHaveCount(10);
    const codes = (await list.getByRole('listitem').allTextContents()).map((c) => c.trim());
    const cont = page.getByRole('button', { name: 'Continue' });
    await expect(cont).toBeDisabled();
    await page.getByRole('checkbox').check();
    await cont.click();

    // The server knows the codes exist; they are not shown again.
    const api = new Api(context.request, server.origin);
    // The page keeps its session token; the cookie alone gets nothing.
    expect((await api.raw('getSession')).status()).toBe(401);
    await api.adoptFromPage(page);
    const status = await api.call('getRecoveryStatus');
    expect(status.remaining).toBe(10);
    expect(status.generatedAt).not.toBeNull();
    expect(codes).toHaveLength(10);

    // Remote access is optional.
    await expect(
      page.getByRole('heading', { name: 'Reach it from your other devices' }),
    ).toBeVisible();
    await page.getByRole('button', { name: 'Skip for now' }).click();

    // Add mail: the demo accounts are already there.
    await expect(page.getByRole('heading', { name: 'Add your mail' })).toBeVisible();
    await expect(page.getByText('nora.castellan@example.com')).toBeVisible();
    await expect(page.getByText('nora@quillmere.example')).toBeVisible();
    await page.getByRole('button', { name: 'Continue' }).click();
    await expect(page.getByRole('heading', { name: 'You’re all set' })).toBeVisible();
    await page.getByRole('button', { name: 'Open inbox' }).click();
    await expect(conversationList(page).getByRole('option').first()).toBeVisible();

    // Reloading lands in the inbox, not in setup again.
    await page.reload();
    await expect(conversationList(page).getByRole('option').first()).toBeVisible();
    expect(net.offOrigin).toEqual([]);
  });

  test('a second browser cannot claim the server again', async ({ context, server, owner }) => {
    void owner;
    const other = await secondDevice(context, server);
    try {
      await other.page.goto(server.origin);
      // Owned: the second device sees sign-in, not setup.
      await expect(other.page.getByRole('heading', { name: /sign in/i })).toBeVisible();
      await expect(other.page.getByRole('heading', { name: 'Claim this server' })).toHaveCount(0);
      // The setup code is spent; the API refuses it.
      const res = await other.api.raw('enroll', {
        body: { code: server.setupCode, deviceName: 'Intruder' },
      });
      expect([401, 409]).toContain(res.status());
      const meta = await other.api.call('getMeta');
      expect(meta.setup).toBe('ready');
    } finally {
      await other.context.close();
    }
  });

  test('a session that stopped before recovery codes resumes at that step', async ({
    page,
    net,
    server,
    api,
  }) => {
    void net;
    await api.enroll(server.setupCode ?? '');
    // This device keeps the session token of its sign-in.
    await page.goto(`${server.origin}/healthz`);
    await page.evaluate((t) => localStorage.setItem('offtray.session.v1', t ?? ''), api.csrf);
    await page.goto(server.origin);
    await expect(page.getByRole('heading', { name: 'Secure your access' })).toBeVisible();
  });
});

test('at http://localhost the server says passkeys are unavailable and the UI explains it', async ({
  page,
  net,
  server,
}) => {
  const local = `http://localhost:${server.port}`;
  net.allowed.add(local);
  await page.goto(local);
  await page.getByLabel('Setup code').fill(server.setupCode ?? '');
  await page.getByRole('button', { name: 'Claim server' }).click();
  await expect(page.getByRole('heading', { name: 'Secure your access' })).toBeVisible();
  // A secure context with a name, but not a registered HTTPS origin: the server's verdict wins.
  await expect(
    page.getByText(
      (await hasPasskeyApi(page))
        ? 'Passkeys need this server’s registered HTTPS address'
        : NO_PASSKEY_API_TEXT,
    ),
  ).toBeVisible();
  await expect(page.getByRole('button', { name: 'Create passkey' })).toHaveCount(0);
  const meta = (await (await page.request.get(`${local}/api/v1/meta`)).json()) as {
    auth: { passkeysAvailable: boolean };
  };
  expect(meta.auth.passkeysAvailable).toBe(false);
  expect(net.offOrigin).toEqual([]);
});
