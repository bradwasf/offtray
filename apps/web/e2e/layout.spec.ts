import { expect, type Page, test } from '@playwright/test';
import { installShell, openApp, rowByText } from './helpers';

const panes = (page: Page) => ({
  sidebar: page.getByRole('navigation', { name: 'Mailboxes' }),
  list: page.getByRole('region', { name: 'Conversation list' }),
  reader: page.getByRole('region', { name: 'Conversation', exact: true }),
});

for (const [width, expected] of [
  [1440, { sidebar: true, list: true, reader: true }],
  [1100, { sidebar: true, list: true, reader: true }],
  [820, { sidebar: false, list: true, reader: true }],
  // An unfolded foldable or a narrow window: list and conversation side by side.
  [650, { sidebar: false, list: true, reader: true }],
  [600, { sidebar: false, list: true, reader: true }],
  [599, { sidebar: false, list: true, reader: false }],
  [390, { sidebar: false, list: true, reader: false }],
] as const) {
  test(`layout at ${width}px`, async ({ page }) => {
    await page.setViewportSize({ width, height: 860 });
    await openApp(page);
    const p = panes(page);
    for (const k of ['sidebar', 'list', 'reader'] as const) {
      if (expected[k]) await expect(p[k]).toBeVisible();
      else await expect(p[k]).toBeHidden();
    }
    // No horizontal page scroll.
    expect(
      await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth),
    ).toBe(true);
    if (width < 600) {
      await rowByText(page, /Lisbon trip/).click();
      await expect(p.reader).toBeVisible();
      await expect(p.list).toBeHidden();
      await page.getByRole('button', { name: 'Back to list' }).click();
      await expect(p.list).toBeVisible();
    }
    if (width < 980) {
      await page.getByRole('button', { name: 'Show sidebar' }).click();
      await expect(p.sidebar).toBeVisible();
    }
  });
}

test('pane dividers resize with the keyboard and remember the width', async ({ page }) => {
  await openApp(page);
  const sep = page.getByRole('separator', { name: 'Resize conversation list' });
  const before = Number(await sep.getAttribute('aria-valuenow'));
  await sep.focus();
  await page.keyboard.press('ArrowRight');
  await page.keyboard.press('ArrowRight');
  await expect(sep).toHaveAttribute('aria-valuenow', String(before + 32));
  await page.reload();
  await expect(page.getByRole('separator', { name: 'Resize conversation list' })).toHaveAttribute(
    'aria-valuenow',
    String(before + 32),
  );
  const stored = await page.evaluate(() => localStorage.getItem('offtray.layout.v1') ?? '');
  // Only layout numbers are stored locally: no mail content.
  expect(Object.keys(JSON.parse(stored) as object).sort()).toEqual([
    'listWidth',
    'sidebarCollapsed',
    'sidebarWidth',
  ]);
  // Everything this app keeps in localStorage: layout, appearance, and the
  // session token (the second credential next to the HttpOnly cookie; useless
  // without it, origin-scoped, removed on sign-out). Never mail or codes.
  expect((await page.evaluate(() => Object.keys(localStorage))).sort()).toEqual([
    'offtray.appearance.v1',
    'offtray.layout.v1',
    'offtray.session.v1',
  ]);
});

test('Mac shell: traffic-light inset, and no controls under the 28px drag strip', async ({
  page,
}) => {
  await installShell(page);
  await openApp(page);
  const header = page.locator('.sidebar__header');
  expect(await header.evaluate((el) => getComputedStyle(el).paddingLeft)).toBe('78px');
  await expect(page.locator('html')).toHaveAttribute('data-shell', 'macos');
  await rowByText(page, /Q3 roadmap/).click();
  await expect(page.locator('#reader-subject')).toBeVisible();
  const topmost = await page.evaluate(() =>
    Math.min(
      ...[...document.querySelectorAll('button, input, a[href], select, textarea, [role="button"]')]
        .map((el) => el.getBoundingClientRect())
        .filter((r) => r.width > 0 && r.height > 0 && r.bottom > 0)
        .map((r) => r.top),
    ),
  );
  expect(topmost).toBeGreaterThanOrEqual(28);
  // Without the shell there is no inset.
});

test('connection state is shown when the event stream drops', async ({ page }) => {
  await openApp(page);
  await page.evaluate(() => window.__FAKE_API__?.setEventsDown(true));
  await expect(page.locator('.connection')).toContainText(/Reconnecting|Can’t reach/);
  await page.evaluate(() => window.__FAKE_API__?.setEventsDown(false));
  await expect(page.locator('.connection')).not.toContainText(/Reconnecting|Can’t reach/, {
    timeout: 15_000,
  });
});

test('no accounts yet: setup resumes at adding mail, with demo data on offer', async ({ page }) => {
  await openApp(page, { scenario: 'empty' });
  await expect(page.getByRole('heading', { name: 'Add your mail' })).toBeVisible();
  await page.getByRole('button', { name: /Explore with demo data/ }).click();
  await expect(page.getByRole('heading', { name: 'You’re all set' })).toBeVisible();
  await page.getByRole('button', { name: 'Open inbox' }).click();
  await expect(page.getByRole('listbox', { name: /conversations/i })).toBeVisible();
});

test('add account: test steps, post-quantum indicator, then create', async ({ page }) => {
  await openApp(page);
  await page.keyboard.press('ControlOrMeta+,');
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('button', { name: 'Accounts' }).click();
  await expect(settings.getByText('Hybrid post-quantum key exchange').first()).toBeVisible();
  await expect(settings.getByText('Classical key exchange').first()).toBeVisible();
  await settings.getByRole('button', { name: 'Add account' }).click();
  await settings.getByRole('button', { name: /Example Mail/ }).click();
  await settings.getByLabel('Email address').fill('sam@example.com');
  await settings.getByLabel('App password').fill('wrong');
  await settings.getByRole('button', { name: 'Test connection' }).click();
  await expect(
    settings.getByText('The server rejected the username or app password.'),
  ).toBeVisible();
  await settings.getByLabel('App password').fill('app-pass-0000');
  await settings.getByRole('button', { name: 'Test again' }).click();
  await expect(settings.getByText('Hybrid post-quantum key exchange').first()).toBeVisible();
  await settings.getByRole('button', { name: 'Add account' }).click();
  await expect(settings.getByText('sam@example.com')).toBeVisible();
});

test('removing an account distinguishes local removal from provider deletion', async ({ page }) => {
  await openApp(page);
  await page.keyboard.press('ControlOrMeta+,');
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await settings.getByRole('button', { name: 'Accounts' }).click();
  await settings.getByRole('button', { name: 'Remove…' }).first().click();
  const confirm = page.getByRole('dialog', { name: /Remove “Personal” from this server/ });
  await expect(confirm).toContainText('does not delete anything at your mail provider');
  await confirm.getByRole('button', { name: 'Cancel' }).click();
});
