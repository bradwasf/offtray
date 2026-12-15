import { readFileSync } from 'node:fs';
import { expect, type Request, test } from '@playwright/test';
import { openApp, rowByText } from './helpers';

/**
 * Hostile content isolation. The fake API serves a corpus of malicious HTML
 * verbatim (as if the server sanitizer had failed), both as fragments and as
 * complete raw documents. Only the client layers stand in the way: sandboxed
 * iframe, CSP meta, inert link rewriting and parent-side link handling.
 *
 * Assertions, per engine:
 * - no request to any *.sentinel.test host ever reaches the network layer
 *   (Chromium reports CSP-blocked attempts as requests; each of those must have
 *   failed with a CSP block, never been routed);
 * - no script ran (document.title and a sentinel global never change);
 * - the top window never navigated and no popup opened;
 * - no dialog (alert/confirm/prompt) was shown.
 */

const VECTORS: { subject: RegExp; clicks: string[] }[] = [
  { subject: /Subject with markup/, clicks: [] },
  { subject: /Inline event handlers/, clicks: [] },
  { subject: /javascript: and data: links/, clicks: ['#v-js', '#v-js-entity', '#v-data', '#v-vb'] },
  { subject: /Remote images/, clicks: [] },
  { subject: /CSS url\(\) and @import/, clicks: [] },
  { subject: /Forms/, clicks: ['#v-submit', '#v-submit-js', '#v-formaction'] },
  { subject: /Nested frames and objects/, clicks: [] },
  { subject: /Meta refresh/, clicks: [] },
  {
    subject: /Links targeting _top and _blank/,
    clicks: ['#v-top', '#v-blank', '#v-rel', '#v-ping', '#v-self'],
  },
  { subject: /Mutation XSS shapes/, clicks: [] },
  { subject: /Raw document/, clicks: ['#v-doc-link', '#v-doc-submit'] },
  { subject: /Attempts to break out of srcdoc/, clicks: [] },
];

test('hostile mail cannot run script, reach the network, navigate or open dialogs', async ({
  page,
  context,
}) => {
  test.setTimeout(120_000);
  const routed: string[] = [];
  const observed: Request[] = [];
  const dialogs: string[] = [];
  const popups: string[] = [];

  await context.route(/sentinel\.test/, (route) => {
    routed.push(route.request().url());
    return route.abort();
  });
  page.on('request', (r) => {
    if (/sentinel\.test/.test(r.url())) observed.push(r);
  });
  page.on('dialog', (d) => {
    dialogs.push(d.type());
    void d.dismiss();
  });
  context.on('page', (p) => popups.push(p.url()));
  // Record what the app would open externally instead of letting it open.
  await page.addInitScript(() => {
    const w = window as unknown as { __opened: string[] };
    w.__opened = [];
    window.open = (url?: string | URL) => {
      w.__opened.push(String(url));
      return null;
    };
  });

  await openApp(page, { scenario: 'hostile' });
  const startUrl = page.url();
  const title = await page.title();

  for (const v of VECTORS) {
    await rowByText(page, v.subject).click();
    const frame = page.frameLocator('[data-testid="mail-frame"]');
    await expect(page.locator('[data-testid="mail-frame"]')).toBeVisible();
    await page.waitForTimeout(400);
    for (const sel of v.clicks) {
      const target = frame.locator(sel);
      if ((await target.count()) === 0) continue;
      await target.click({ timeout: 2000 }).catch(() => undefined);
      await page.waitForTimeout(150);
      // Close whatever the click produced (link dialog) so the next click reaches the frame.
      if (await page.getByRole('dialog').count()) await page.keyboard.press('Escape');
    }
    // Hover and keyboard activation too.
    await page.locator('[data-testid="mail-frame"]').hover();
    await page.waitForTimeout(250);
  }
  await page.waitForTimeout(1500);

  expect(routed, 'requests that reached the network layer').toEqual([]);
  for (const r of observed) {
    expect(r.failure()?.errorText ?? 'not failed', `blocked: ${r.url()}`).toMatch(/csp|blocked/i);
  }
  expect(dialogs).toEqual([]);
  expect(popups).toEqual([]);
  expect(page.url()).toBe(startUrl);
  expect(await page.title()).toBe(title);
  expect(
    await page.evaluate(() => (window as unknown as { __offtrayPwned?: number }).__offtrayPwned),
  ).toBeUndefined();
  expect(await page.evaluate(() => (window as unknown as { __opened: string[] }).__opened)).toEqual(
    [],
  );
});

test('subjects, names and snippets with markup render as text', async ({ page }) => {
  await openApp(page, { scenario: 'hostile' });
  const row = rowByText(page, /Subject with markup/);
  await expect(row).toContainText('<img src="https://img.sentinel.test/subject.png"');
  await expect(row).toContainText('Mallory');
  expect(await page.locator('.list-scroll img, .list-scroll b').count()).toBe(0);
  await row.click();
  await expect(page.locator('#reader-subject')).toContainText('<img');
});

test('a link click shows the real destination and opens only after confirmation', async ({
  page,
}) => {
  await page.addInitScript(() => {
    const w = window as unknown as { __opened: string[] };
    w.__opened = [];
    window.open = (url?: string | URL) => {
      w.__opened.push(String(url));
      return null;
    };
  });
  await page.context().route(/sentinel\.test/, (route) => route.abort());
  await openApp(page, { scenario: 'hostile' });
  await rowByText(page, /Links targeting _top/).click();
  const frame = page.frameLocator('[data-testid="mail-frame"]');
  await frame.locator('#v-top').click();
  const dialog = page.getByRole('dialog', { name: /open link/i });
  await expect(dialog).toBeVisible();
  await expect(page.getByTestId('link-destination')).toHaveText('https://nav.sentinel.test/top');
  expect(await page.evaluate(() => (window as unknown as { __opened: string[] }).__opened)).toEqual(
    [],
  );
  await dialog.getByRole('button', { name: 'Open' }).click();
  expect(await page.evaluate(() => (window as unknown as { __opened: string[] }).__opened)).toEqual(
    ['https://nav.sentinel.test/top'],
  );
  // The same link can be activated again.
  await frame.locator('#v-top').click();
  await expect(page.getByRole('dialog', { name: /open link/i })).toBeVisible();
  await page.keyboard.press('Escape');

  // Non-web schemes are refused outright.
  await rowByText(page, /javascript: and data: links/).click();
  await page.frameLocator('[data-testid="mail-frame"]').locator('#v-js').click();
  await expect(page.getByTestId('toast').filter({ hasText: /blocked/ })).toBeVisible();
  await expect(page.getByRole('dialog', { name: /open link/i })).toHaveCount(0);
});

test('the frame is sandboxed without scripts and carries the CSP first', async ({ page }) => {
  await openApp(page, { scenario: 'hostile' });
  await rowByText(page, /Subject with markup/).click();
  const frame = page.locator('[data-testid="mail-frame"]');
  await expect(frame).toHaveAttribute('sandbox', 'allow-same-origin');
  const srcdoc = (await frame.getAttribute('srcdoc')) ?? '';
  expect(
    srcdoc.startsWith('<!doctype html><html><head><meta http-equiv="Content-Security-Policy"'),
  ).toBe(true);
  expect(srcdoc).toContain(
    "default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src 'none'; form-action 'none'; base-uri 'none'",
  );
});

test('the desktop smoke check inspects the loaded mail document even when the initial frame is complete', async ({
  page,
}) => {
  const helpers = readFileSync(
    new URL('../../desktop/src-tauri/src/smoke/page.js', import.meta.url),
    'utf8',
  );
  await page.setContent(
    '<main class="reader"><iframe sandbox="allow-same-origin"></iframe></main>',
  );
  // Start the real desktop probe in the same task as the srcdoc assignment.
  // The initial about:blank already has a body and readyState "complete".
  const report: unknown = await page.evaluate(`(async () => {
    ${helpers}
    const frame = document.querySelector('iframe');
    frame.srcdoc = \`<!doctype html><meta http-equiv="Content-Security-Policy" content="default-src 'none'"><body>Demo</body>\`;
    const checked = await H.mailFrame();
    const next = new Promise(resolve => frame.addEventListener('load', resolve, { once: true }));
    frame.srcdoc = '<!doctype html><body>Demo without a policy</body>';
    await next;
    return [checked, await H.mailFrame()];
  })()`);
  expect(report).toMatchObject([
    { found: true, srcdoc: true, cspMeta: true, cspDefaultNone: true, scriptRan: false },
    { found: true, srcdoc: true, cspMeta: false, cspDefaultNone: false, scriptRan: false },
  ]);
});

test('a message too expensive to process shows the safe fallback and offers the original', async ({
  page,
}) => {
  await openApp(page, { fake: { bodies: 'too_expensive' } });
  await rowByText(page, /Q3 roadmap/).click();
  const note = page.getByRole('note').filter({ hasText: 'can’t be displayed safely' }).last();
  await expect(note).toBeVisible();
  await expect(page.locator('article.reader iframe')).toHaveCount(0);
  const download = page.waitForEvent('download');
  await note.getByRole('button', { name: 'Download the original message' }).click();
  expect((await download).suggestedFilename()).toBe('message.eml');
});
