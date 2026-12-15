import AxeBuilder from '@axe-core/playwright';
import { type Page, expect, test } from '@playwright/test';
import { BASE } from '../playwright.config';

const PAGES = [
  '',
  'features/',
  'security/',
  'providers/',
  'download/',
  'docs/',
  'releases/',
  'faq/',
  '404.html',
];
const VIEWPORTS = {
  phone: { width: 320, height: 640 },
  desktop: { width: 1280, height: 800 },
} as const;

/** Fails the test on any request to another origin and on any console error (CSP violations included). */
function guard(page: Page) {
  const offsite: string[] = [];
  const errors: string[] = [];
  page.on('request', (r) => {
    if (!r.url().startsWith('http://127.0.0.1:')) offsite.push(r.url());
  });
  page.on('console', (m) => {
    if (m.type() === 'error') errors.push(m.text());
  });
  page.on('pageerror', (e) => errors.push(e.message));
  return { offsite, errors };
}

async function scan(page: Page, label: string) {
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    .analyze();
  const summary = results.violations.map(
    (v) =>
      `${v.id}: ${v.nodes.length} (${v.nodes
        .slice(0, 3)
        .map((n) => n.target.join(' '))
        .join(' | ')})`,
  );
  expect(summary, label).toEqual([]);
}

for (const theme of ['dark', 'light'] as const) {
  for (const [size, viewport] of Object.entries(VIEWPORTS)) {
    test.describe(`${theme} ${size}`, () => {
      test.use({ viewport, colorScheme: theme });

      for (const path of PAGES) {
        test(`/${path} renders, fits and passes axe`, async ({ page }) => {
          const { offsite, errors } = guard(page);
          await page.goto(`${BASE}${path}`);
          await expect(page.locator('h1')).toBeVisible();
          await expect(page.getByRole('navigation', { name: 'Main' })).toBeVisible();
          // Load every lazy image the page shows, then check nothing came from elsewhere.
          await page.evaluate(() => window.scrollTo(0, document.body.scrollHeight));
          await page.waitForLoadState('networkidle');
          const overflow = await page.evaluate(
            () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
          );
          expect(overflow, 'horizontal page scroll').toBeLessThanOrEqual(0);
          const broken = await page.evaluate(() =>
            [...document.images]
              .filter((img) => img.checkVisibility() && img.complete && img.naturalWidth === 0)
              .map((img) => img.currentSrc || img.src),
          );
          expect(broken).toEqual([]);
          await scan(page, `${path} ${theme} ${size}`);
          expect(offsite).toEqual([]);
          expect(errors).toEqual([]);
        });
      }
    });
  }
}

test.describe('theme', () => {
  test('follows the system, and the switch overrides and persists', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'dark' });
    await page.goto(BASE);
    const html = page.locator('html');
    await expect(html).not.toHaveAttribute('data-theme');
    const background = () => page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(await background()).toBe('rgb(11, 12, 14)');
    await expect(page.locator('.shot--hero .shot__img--dark')).toBeVisible();
    await expect(page.locator('.shot--hero .shot__img--light')).toBeHidden();

    const toggle = page.getByRole('button', { name: 'Switch to light theme' });
    await toggle.click();
    await expect(html).toHaveAttribute('data-theme', 'light');
    expect(await background()).toBe('rgb(255, 255, 255)');
    await expect(page.locator('.shot--hero .shot__img--light')).toBeVisible();
    await expect(page.getByRole('button', { name: 'Switch to dark theme' })).toBeVisible();

    await page
      .getByRole('navigation', { name: 'Main' })
      .getByRole('link', { name: 'Security' })
      .click();
    await expect(page).toHaveURL(new RegExp(`${BASE}security/$`));
    await expect(html).toHaveAttribute('data-theme', 'light');

    // Choosing the system's own theme again forgets the override.
    await page.getByRole('button', { name: 'Switch to dark theme' }).click();
    await expect(html).toHaveAttribute('data-theme', 'dark');
    expect(await page.evaluate(() => localStorage.length)).toBe(0);
  });

  test('a light system shows the light screenshots', async ({ page }) => {
    await page.emulateMedia({ colorScheme: 'light' });
    await page.goto(BASE);
    await expect(page.locator('.shot--hero .shot__img--light')).toBeVisible();
    await expect(page.locator('.shot--hero .shot__img--dark')).toBeHidden();
  });
});

test.describe('without JavaScript', () => {
  test.use({ javaScriptEnabled: false });

  test('every page is readable and the theme switch stays hidden', async ({ page }) => {
    for (const path of PAGES) {
      await page.goto(`${BASE}${path}`);
      await expect(page.locator('h1')).toBeVisible();
      await expect(page.locator('#theme-toggle')).toBeHidden();
    }
    await page.goto(`${BASE}providers/`);
    await expect(page.getByRole('region', { name: 'Providers and their status' })).toContainText(
      'IMAP',
    );
  });
});

test.describe('navigation', () => {
  test('keyboard users can skip to the content and every nav link works', async ({
    page,
    browserName,
  }) => {
    await page.goto(BASE);
    // WebKit moves focus to links with Alt+Tab (Safari's default "Tab highlights" setting is off).
    await page.keyboard.press(browserName === 'webkit' ? 'Alt+Tab' : 'Tab');
    const skip = page.getByRole('link', { name: 'Skip to content' });
    await expect(skip).toBeFocused();
    await expect(skip).toBeVisible();
    await page.keyboard.press('Enter');
    await expect(page.locator('#main')).toBeFocused();

    const nav = page.getByRole('navigation', { name: 'Main' });
    for (const label of [
      'Features',
      'Security',
      'Providers',
      'Download',
      'Docs',
      'Releases',
      'FAQ',
    ]) {
      await nav.getByRole('link', { name: label }).click();
      await expect(nav.getByRole('link', { name: label })).toHaveAttribute('aria-current', 'page');
      await expect(page.locator('h1')).toBeVisible();
    }
  });

  test('the download page says plainly whether a release exists', async ({ page }) => {
    await page.goto(`${BASE}download/`);
    const latest = page.locator(`a[href*="/releases/tag/v"]`);
    const noRelease = page.getByText('There is no prebuilt download yet.', { exact: false });
    // Exactly one of the two is on the page.
    expect((await latest.count()) + (await noRelease.count())).toBe(1);
  });
});

test.describe('product tour and mobile navigation', () => {
  test.use({ javaScriptEnabled: false, viewport: { width: 375, height: 812 } });

  test('all views, navigation and FAQ work without scripting', async ({ page }) => {
    await page.goto(BASE);
    const tour = page.getByRole('region', { name: 'Product tour' });
    for (const [label, alt] of [
      ['Commands', 'command palette open'],
      ['Compose', 'composer open'],
      ['Inbox', 'inbox with a conversation'],
    ] as const) {
      await tour.getByText(label, { exact: true }).click();
      await expect(tour.getByRole('radio', { name: label, exact: true })).toBeChecked();
      await expect(tour.getByRole('img')).toHaveCount(1);
      await expect(tour.getByRole('img')).toHaveAttribute('alt', new RegExp(alt));
    }
    await page.locator('.mobile-menu summary').click();
    await page.getByRole('link', { name: 'FAQ' }).click();
    const question = page.locator('#download');
    await question.locator('summary').click();
    await expect(question.getByRole('link')).toBeVisible();
    await question.getByRole('link').click();
    await expect(page.locator('#copy-install')).toBeHidden();
    await expect(page.locator('#install-commands')).toBeVisible();
  });
});

test('copy uses the displayed commands and reports a denied clipboard', async ({ page }) => {
  // Keep the test independent of the system clipboard and browser permissions.
  await page.addInitScript(() => {
    Object.defineProperty(navigator, 'clipboard', {
      value: {
        writeText(text: string) {
          if (document.body.dataset.copied) return Promise.reject(new Error('denied'));
          document.body.dataset.copied = text;
          return Promise.resolve();
        },
      },
    });
  });
  await page.goto(BASE + 'download/');
  const button = page.locator('#copy-install');
  const commands = await page.locator('#install-commands code').innerText();
  await button.click();
  await expect(button).toHaveText('Copied');
  await expect(page.locator('body')).toHaveAttribute('data-copied', commands);
  await button.click();
  await expect(button).toHaveText('Select and copy manually');
});
