import { expect, type Page, test } from '@playwright/test';
import { fakeUrl, openApp, openSettings, rowByText } from './helpers';

/** Design review captures (synthetic data only). Written to apps/web/screenshots (git-ignored). */
const OUT = 'screenshots';
const shot = (page: Page, name: string) => page.screenshot({ path: `${OUT}/${name}.png` });

async function images(page: Page) {
  // Remote images are fabricated: answer them locally, never from the network.
  await page.context().route(/images\.fieldnotes\.example\.com/, (route) =>
    route.fulfill({
      contentType: 'image/svg+xml',
      body: '<svg xmlns="http://www.w3.org/2000/svg" width="560" height="280"><rect width="100%" height="100%" fill="#d9d2c3"/><circle cx="420" cy="90" r="40" fill="#efe7d6"/><path d="M0 220 L140 150 L260 210 L380 130 L560 230 L560 280 L0 280Z" fill="#b8ad97"/></svg>',
    }),
  );
}

for (const theme of ['dark', 'light'] as const) {
  test.describe(theme, () => {
    test.beforeEach(async ({ page }) => {
      await page.clock.setFixedTime(new Date('2026-12-01T16:20:00'));
      await images(page);
    });

    test('inbox with reader', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Q3 roadmap/).click();
      await expect(page.locator('.message').last()).toBeVisible();
      await page.waitForTimeout(900);
      await page.mouse.move(700, 600);
      await shot(page, `${theme}-01-inbox-reader`);
    });

    test('html newsletter on paper with blocked images', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Issue 142/).click();
      await page.waitForTimeout(900);
      await shot(page, `${theme}-02-newsletter-blocked`);
      await page.getByRole('button', { name: 'Load images' }).click();
      await page.waitForTimeout(900);
      await shot(page, `${theme}-03-newsletter-images`);
    });

    test('compose reply', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Lisbon trip/).click();
      await expect(page.locator('.message').last()).toBeVisible();
      await page.keyboard.press('r');
      const composer = page.getByTestId('composer');
      await composer
        .getByRole('textbox', { name: 'Message' })
        .pressSequentially('The second one looks perfect. Balcony wins. ');
      await page.waitForTimeout(1500);
      await shot(page, `${theme}-04-compose`);
    });

    test('command palette', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Interview loop/).click();
      await page.keyboard.press('ControlOrMeta+k');
      await page.keyboard.type('mar');
      await page.waitForTimeout(300);
      await shot(page, `${theme}-05-palette`);
    });

    test('search', async ({ page }) => {
      await openApp(page, { theme });
      await page.keyboard.press('/');
      await page.keyboard.type('from:maya has:attachment');
      await page.keyboard.press('Enter');
      await page.waitForTimeout(600);
      await rowByText(page, /Q3 roadmap/).click();
      await page.waitForTimeout(700);
      await shot(page, `${theme}-06-search`);
    });

    test('settings', async ({ page }) => {
      await openApp(page, { theme });
      await page.keyboard.press('ControlOrMeta+,');
      await page.waitForTimeout(300);
      await shot(page, `${theme}-07-settings-appearance`);
      await page
        .getByRole('dialog', { name: 'Settings' })
        .getByRole('button', { name: 'Accounts' })
        .click();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-08-settings-accounts`);
    });

    test('selection and context menu', async ({ page }) => {
      await openApp(page, { theme });
      await rowByText(page, /Q3 roadmap/).click({ modifiers: ['ControlOrMeta'] });
      await rowByText(page, /Build #4821/).click({ modifiers: ['Shift'] });
      await rowByText(page, /Lisbon trip/).click({ button: 'right' });
      await page.waitForTimeout(300);
      await shot(page, `${theme}-09-selection-menu`);
    });

    test('compact density', async ({ page }) => {
      await openApp(page, { theme, density: 'compact' });
      await rowByText(page, /Lisbon trip/).click();
      await page.waitForTimeout(800);
      await shot(page, `${theme}-10-compact`);
    });

    for (const width of [1100, 820, 600, 390]) {
      test(`width ${width}`, async ({ page }) => {
        await page.setViewportSize({ width, height: width < 700 ? 844 : 860 });
        await openApp(page, { theme });
        await shot(page, `${theme}-11-w${width}-list`);
        await rowByText(page, /Q3 roadmap/).click();
        await page.waitForTimeout(900);
        await shot(page, `${theme}-12-w${width}-reader`);
      });
    }

    test('add mail (setup)', async ({ page }) => {
      await openApp(page, { theme, scenario: 'empty' });
      await expect(page.getByRole('heading', { name: 'Add your mail' })).toBeVisible();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-13-setup-add-mail`);
    });

    test('empty and shortcuts', async ({ page }) => {
      await openApp(page, { theme });
      await page.getByRole('button', { name: 'More' }).click();
      await page.getByRole('button', { name: 'Trash' }).click();
      await page.keyboard.press('Shift+U');
      await page.waitForTimeout(500);
      await shot(page, `${theme}-14-empty-filtered`);
      await page.keyboard.press('Shift+?');
      await page.waitForTimeout(300);
      await shot(page, `${theme}-15-shortcuts`);
    });

    test('boot: unreachable and wrong server', async ({ page }) => {
      await page.emulateMedia({ colorScheme: theme });
      await page.goto(fakeUrl({ fake: { meta: 'down' } }));
      await expect(page.getByRole('heading', { name: /Can’t reach/ })).toBeVisible();
      await shot(page, `${theme}-16-boot-unreachable`);
      await page.goto(fakeUrl({ fake: { meta: 'v2' } }));
      await expect(page.getByRole('heading', { name: /don’t match/ })).toBeVisible();
      await shot(page, `${theme}-16-boot-incompatible`);
    });

    test('sign in', async ({ page }) => {
      await page.emulateMedia({ colorScheme: theme });
      await page.goto(fakeUrl({ fake: { auth: 'signed-out', lockout: 300 } }));
      await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible();
      await shot(page, `${theme}-17-sign-in`);
      await page.getByRole('button', { name: /Use a recovery code/ }).click();
      await page.getByLabel('Recovery code').fill('R7KD2-M4Q');
      await shot(page, `${theme}-18-sign-in-recovery`);
      await page.getByRole('button', { name: /Other ways/ }).click();
      await page.getByRole('button', { name: /Enter a pairing code/ }).click();
      for (let i = 0; i < 5; i += 1) {
        await page.getByLabel('Pairing code').fill(`ZZZZ-ZZZZ-ZZZ${i}`);
        await page.getByRole('button', { name: 'Sign in', exact: true }).click();
        await page.waitForTimeout(80);
      }
      await expect(page.getByTestId('lockout')).toBeVisible();
      await shot(page, `${theme}-18-sign-in-lockout`);
    });

    test('first-run setup', async ({ page }) => {
      await page.emulateMedia({ colorScheme: theme });
      await page.goto(fakeUrl({ scenario: 'empty', theme, fake: { auth: 'needs-owner' } }));
      await expect(page.getByRole('heading', { name: 'Claim this server' })).toBeVisible();
      const code = await page.evaluate(() => window.__FAKE_API__?.setupCode ?? '');
      await page.getByLabel('Setup code').fill(code.slice(0, 9));
      await shot(page, `${theme}-19-setup-claim`);
      await page.getByLabel('Setup code').fill(code);
      await page.getByRole('button', { name: 'Claim server' }).click();
      await expect(page.getByRole('heading', { name: 'Secure your access' })).toBeVisible();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-20-setup-secure`);
      await page.getByRole('button', { name: 'Show my recovery codes' }).click();
      await expect(page.getByTestId('recovery-codes')).toBeVisible();
      await page.getByTestId('recovery-codes').scrollIntoViewIfNeeded();
      await shot(page, `${theme}-20-setup-recovery-codes`);
      await page.getByLabel('I saved these codes somewhere safe').check();
      await page.getByRole('button', { name: 'Continue' }).click();
      await expect(page.getByRole('heading', { name: /Reach it from/ })).toBeVisible();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-21-setup-remote`);
      await page.getByLabel('Add an address').fill('https://offtray.tailnet-name.ts.net');
      await page.getByLabel('Add an address').press('Enter');
      await page.getByRole('button', { name: 'Save addresses' }).click();
      await page.getByRole('button', { name: 'Save addresses' }).scrollIntoViewIfNeeded();
      await shot(page, `${theme}-21-setup-remote-saved`);
      await page.getByRole('button', { name: 'Continue' }).click();
      await page.getByRole('button', { name: /Gmail/ }).click();
      await page.getByLabel('Client ID').fill('1234567890-test.apps.example.com');
      await page.getByRole('button', { name: 'Continue' }).click();
      await expect(page.getByLabel('Redirect URI')).toBeVisible();
      await shot(page, `${theme}-22-setup-gmail`);
      await page.getByRole('button', { name: 'All providers' }).click();
      await page.getByRole('button', { name: /Explore with demo data/ }).click();
      await expect(page.getByRole('heading', { name: 'You’re all set' })).toBeVisible();
      await shot(page, `${theme}-23-setup-done`);
    });

    test('setup at phone width', async ({ page }) => {
      await page.setViewportSize({ width: 390, height: 844 });
      await page.emulateMedia({ colorScheme: theme });
      await page.goto(
        fakeUrl({ scenario: 'empty', theme, fake: { mode: 'headless', recovery: 0, passkeys: 0 } }),
      );
      await expect(page.getByRole('heading', { name: 'Secure your access' })).toBeVisible();
      await shot(page, `${theme}-24-w390-setup`);
      await page.goto(fakeUrl({ fake: { auth: 'signed-out' } }));
      await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible();
      await shot(page, `${theme}-24-w390-sign-in`);
    });

    test('settings: devices & security, hosting', async ({ page }) => {
      await openApp(page, { theme });
      const settings = await openSettings(page, 'Devices & security');
      await settings.getByRole('button', { name: 'Add a device' }).click();
      await expect(settings.getByTestId('pairing-code')).toBeVisible();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-25-settings-security`);
      await settings.getByRole('navigation').getByRole('button', { name: 'Hosting' }).click();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-26-settings-hosting`);
    });

    test('session ended mid-compose', async ({ page }) => {
      await page.emulateMedia({ colorScheme: theme });
      await openApp(page, { theme });
      await page.keyboard.press('c');
      const composer = page.getByTestId('composer');
      await composer.getByLabel('Subject').fill('Budget notes');
      await page.evaluate(() => window.__FAKE_API__?.endSession());
      await expect(page.getByRole('heading', { name: 'Sign in' })).toBeVisible();
      await shot(page, `${theme}-27-session-ended`);
    });

    // Phone, unfolded foldable, tablet in both orientations, desktop: by width only.
    for (const [label, width, height] of [
      ['w360-phone', 360, 780],
      ['w673-foldable', 673, 841],
      ['w820-tablet-portrait', 820, 1180],
      ['w1180-tablet-landscape', 1180, 820],
      ['w1440-desktop', 1440, 900],
    ] as const) {
      test(`responsive: ${label}`, async ({ page }) => {
        await page.setViewportSize({ width, height });
        await openApp(page, { theme });
        await page.waitForTimeout(300);
        await shot(page, `${theme}-28-${label}-list`);
        await rowByText(page, /Lisbon trip/).click();
        await expect(page.locator('.message').last()).toBeVisible();
        await page.waitForTimeout(700);
        await shot(page, `${theme}-28-${label}-reader`);
        if (width < 980) {
          if (width < 600) await page.getByRole('button', { name: 'Back to list' }).click();
          await page.getByRole('button', { name: 'Show sidebar' }).click();
          await page.waitForTimeout(300);
          await shot(page, `${theme}-28-${label}-drawer`);
          await page.keyboard.press('Escape');
        }
        await page.keyboard.press('c');
        await page
          .getByTestId('composer')
          .getByRole('textbox', { name: 'Message' })
          .pressSequentially('Sketching the plan. ');
        await page.waitForTimeout(500);
        await shot(page, `${theme}-28-${label}-compose`);
      });
    }

    test('phone: swipe tray, offline shell, install guide', async ({ page }) => {
      await page.setViewportSize({ width: 360, height: 780 });
      await openApp(page, { theme });
      const row = page
        .getByRole('listbox', { name: /conversations/i })
        .getByRole('option')
        .nth(1);
      const box = await row.boundingBox();
      if (box) {
        const base = { pointerId: 9, pointerType: 'touch', isPrimary: true, bubbles: true };
        const y = box.y + box.height / 2;
        await row.dispatchEvent('pointerdown', { ...base, clientX: 300, clientY: y });
        for (const x of [290, 260, 220, 190])
          await row.dispatchEvent('pointermove', { ...base, clientX: x, clientY: y });
        await row.dispatchEvent('pointerup', { ...base, clientX: 190, clientY: y });
      }
      await page.waitForTimeout(400);
      await shot(page, `${theme}-29-w360-swipe-tray`);
      await page.evaluate(() => window.__FAKE_API__?.setEventsDown(true));
      await page.waitForTimeout(1500);
      await shot(page, `${theme}-29-w360-reconnecting`);
      await page.evaluate(() => window.__FAKE_API__?.setEventsDown(false));
      const settings = await openSettings(page, 'Install on your devices');
      await expect(
        settings.getByRole('heading', { name: 'Install on your devices' }),
      ).toBeVisible();
      await page.waitForTimeout(300);
      await shot(page, `${theme}-29-w360-install`);
      await page.goto(fakeUrl({ theme, fake: { meta: 'down' } }));
      await page.waitForTimeout(800);
      await shot(page, `${theme}-29-w360-server-unreachable`);
    });
  });
}
