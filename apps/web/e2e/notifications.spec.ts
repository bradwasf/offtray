import { expect, type Page, test } from '@playwright/test';
import { installShell, openApp, openSettings } from './helpers';

/**
 * Settings › Notifications on the fake API. The browser's push machinery is
 * replaced before the page loads (no service worker or push service is
 * contacted): `Notification.requestPermission` answers `window.__pushAnswer`
 * and records whether it ran inside a user gesture, and the
 * `PushManager` returns a synthetic subscription.
 */
async function fakeBrowserPush(
  page: Page,
  opts: { answer?: NotificationPermission; supported?: boolean } = {},
) {
  await page.addInitScript(
    ({ answer, supported }) => {
      const w = window as unknown as Record<string, unknown>;
      const log: string[] = [];
      w.__pushLog = log;
      if (!supported) {
        Reflect.deleteProperty(window, 'PushManager');
        Object.defineProperty(navigator, 'serviceWorker', { configurable: true, value: undefined });
        Reflect.deleteProperty(Navigator.prototype, 'serviceWorker');
        return;
      }
      let permission: NotificationPermission = 'default';
      class FakeNotification {
        static get permission() {
          return permission;
        }
        static requestPermission() {
          log.push(navigator.userActivation?.isActive === false ? 'prompt:no-gesture' : 'prompt');
          permission = answer;
          return Promise.resolve(answer);
        }
      }
      w.Notification = FakeNotification;
      if (!('PushManager' in window)) w.PushManager = class {};
      let current: object | null = null;
      const makeSub = (key: ArrayBuffer) => ({
        endpoint: 'https://fcm.googleapis.com/fcm/send/e2e-synthetic',
        options: { applicationServerKey: key },
        toJSON: () => ({
          endpoint: 'https://fcm.googleapis.com/fcm/send/e2e-synthetic',
          expirationTime: null,
          keys: { p256dh: 'BPsyntheticKeyForTests', auth: 'syntheticAuth' },
        }),
        unsubscribe: () => {
          log.push('unsubscribe');
          current = null;
          return Promise.resolve(true);
        },
      });
      const registration = {
        pushManager: {
          getSubscription: () => Promise.resolve(current),
          subscribe: (o: { applicationServerKey: Uint8Array }) => {
            log.push('subscribe');
            current = makeSub(o.applicationServerKey.slice().buffer);
            return Promise.resolve(current);
          },
        },
      };
      Object.defineProperty(navigator, 'serviceWorker', {
        configurable: true,
        value: {
          ready: Promise.resolve(registration),
          register: () => Promise.resolve(registration),
          getRegistration: () => Promise.resolve(registration),
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
        },
      });
    },
    { answer: opts.answer ?? 'granted', supported: opts.supported ?? true },
  );
}

const pushLog = (page: Page) =>
  page.evaluate(() => (window as unknown as { __pushLog: string[] }).__pushLog);

const fakePush = <T>(page: Page, fn: string) =>
  page.evaluate((f) => {
    const push = window.__FAKE_API__?.push as unknown as Record<string, unknown>;
    return push[f] as T;
  }, fn);

test('turn on, test and turn off notifications for this device', async ({ page }) => {
  await fakeBrowserPush(page);
  await openApp(page);
  const settings = await openSettings(page, 'Notifications');
  await expect(settings.getByText('What the push service sees.')).toBeVisible();
  await expect(settings.getByText('never who sent it, the subject')).toBeVisible();
  await expect(settings.getByText('Notifications are off.')).toBeVisible();
  await expect(settings.getByText('No devices yet.')).toBeVisible();
  expect(await pushLog(page)).toEqual([]);

  await settings.getByRole('button', { name: 'Turn on' }).click();
  await expect(settings.getByText('Notifications are on.')).toBeVisible();
  expect(await pushLog(page)).toEqual(['prompt', 'subscribe']);
  const sent = await page.evaluate(
    () => window.__FAKE_API__?.calls.filter((c) => c.route === 'createPushSubscription')[0]?.body,
  );
  expect(sent).toEqual({
    endpoint: 'https://fcm.googleapis.com/fcm/send/e2e-synthetic',
    keys: { p256dh: 'BPsyntheticKeyForTests', auth: 'syntheticAuth' },
  });
  const devices = settings.getByRole('list').filter({ hasText: 'This device' });
  await expect(devices.getByText('Google Firebase Cloud Messaging')).toBeVisible();

  await settings.getByRole('button', { name: 'Send a test' }).click();
  await expect(page.getByText('Test sent. It should arrive in a few seconds.')).toBeVisible();
  expect(await fakePush<unknown[]>(page, 'sent')).toHaveLength(1);

  await settings.getByRole('button', { name: 'Turn off' }).click();
  await expect(settings.getByText('Notifications are off.')).toBeVisible();
  expect(await pushLog(page)).toContain('unsubscribe');
  await expect(settings.getByText('No devices yet.')).toBeVisible();
});

test('preferences: master switch, count, quiet hours and accounts', async ({ page }) => {
  await fakeBrowserPush(page);
  await openApp(page);
  const settings = await openSettings(page, 'Notifications');
  const prefs = () =>
    page.evaluate(
      () => window.__FAKE_API__?.push.preferences as unknown as Record<string, unknown>,
    );

  const count = settings.getByRole('switch', { name: 'Include the number of new messages' });
  await expect(count).toHaveAttribute('aria-checked', 'false');
  await count.click();
  await expect.poll(async () => (await prefs()).includeCount).toBe(true);

  await settings.getByRole('switch', { name: 'Quiet hours' }).click();
  await expect.poll(async () => (await prefs()).quietHours).toEqual({ start: 22, end: 7 });
  await settings.getByLabel('From').selectOption('23');
  await settings.getByLabel('Until').selectOption('6');
  await expect.poll(async () => (await prefs()).quietHours).toEqual({ start: 23, end: 6 });

  const accounts = settings.getByRole('group', { name: 'Accounts' });
  const first = accounts.getByRole('switch').first();
  await first.click();
  await expect.poll(async () => ((await prefs()).mutedAccountIds as string[]).length).toBe(1);
  await first.click();
  await expect.poll(async () => ((await prefs()).mutedAccountIds as string[]).length).toBe(0);

  await settings.getByRole('switch', { name: 'Notify about new email' }).click();
  await expect.poll(async () => (await prefs()).enabled).toBe(false);
  await expect(count).toBeDisabled();
});

test('another device can be removed from the list', async ({ page }) => {
  await fakeBrowserPush(page);
  await openApp(page);
  await page.evaluate(() => {
    const api = window.__FAKE_API__;
    const other = api?.db.sessions.find((s) => !s.current);
    if (api && other) api.push.addOther(other.id, other.deviceName);
  });
  const settings = await openSettings(page, 'Notifications');
  const rows = settings.locator('.device');
  await expect(rows).toHaveCount(1);
  await expect(rows.first()).toContainText('Apple Push');
  await rows.first().getByRole('button', { name: 'Remove' }).click();
  const confirm = page.getByRole('dialog', { name: /Stop notifying/ });
  await confirm.getByRole('button', { name: 'Stop notifications' }).click();
  await expect(settings.getByText('No devices yet.')).toBeVisible();
});

test('a refused permission subscribes nothing and says what to do', async ({ page }) => {
  await fakeBrowserPush(page, { answer: 'denied' });
  await openApp(page);
  const settings = await openSettings(page, 'Notifications');
  await settings.getByRole('button', { name: 'Turn on' }).click();
  await expect(page.getByText(/Notifications are blocked for this site/).first()).toBeVisible();
  expect(await pushLog(page)).toEqual(['prompt']);
  const created = await page.evaluate(
    () => window.__FAKE_API__?.calls.filter((c) => c.route === 'createPushSubscription').length,
  );
  expect(created).toBe(0);
});

test('a browser without Web Push is told so and offered no button', async ({ page }) => {
  await fakeBrowserPush(page, { supported: false });
  await openApp(page);
  const settings = await openSettings(page, 'Notifications');
  await expect(settings.getByText('This browser can’t receive push notifications.')).toBeVisible();
  await expect(settings.getByRole('button', { name: 'Turn on' })).toHaveCount(0);
  // Preferences and the device list stay usable.
  await expect(settings.getByRole('switch', { name: 'Notify about new email' })).toBeVisible();
});

test('the Mac app points to its own notifications', async ({ page }) => {
  await installShell(page);
  await fakeBrowserPush(page);
  await openApp(page);
  const settings = await openSettings(page, 'Notifications');
  await expect(settings.getByText(/The Mac app shows its own notifications/)).toBeVisible();
  await expect(settings.getByRole('button', { name: 'Turn on' })).toHaveCount(0);
});

test.describe('on an iPhone outside the Home Screen', () => {
  test.use({
    userAgent:
      'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1',
  });

  test('explains Add to Home Screen', async ({ page }) => {
    await fakeBrowserPush(page);
    await openApp(page);
    const settings = await openSettings(page, 'Notifications');
    await expect(settings.getByText(/Add to Home Screen/)).toBeVisible();
    await expect(settings.getByRole('button', { name: 'Turn on' })).toHaveCount(0);
  });
});
