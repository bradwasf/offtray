import AxeBuilder from '@axe-core/playwright';
import { expect, type Page, test } from '@playwright/test';
import { openApp, openSettings, rowByText } from './helpers';

const AI_ROUTES = [
  'getAiSettings',
  'updateAiSettings',
  'listAiModels',
  'runAiTask',
  'cancelAiTask',
];

const routesCalled = (page: Page) =>
  page.evaluate(() => (window.__FAKE_API__?.calls ?? []).map((c) => c.route as string));

/** Actions other than the automatic "mark read" on opening a conversation. */
const actionsTaken = (page: Page) =>
  page.evaluate(() =>
    (window.__FAKE_API__?.calls ?? [])
      .filter((c) => c.route === 'performAction')
      .map((c) => (c.body as { type: string }).type)
      .filter((t) => t !== 'mark_read'),
  );

const tools = (page: Page) => page.getByRole('toolbar', { name: 'Local AI tools' });

async function openRoadmap(page: Page) {
  await rowByText(page, /Q3 roadmap/).click();
  await expect(page.locator('#reader-subject')).toBeVisible();
}

async function axe(page: Page, label: string) {
  const results = await new AxeBuilder({ page })
    .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
    .exclude('[data-testid="mail-frame"]')
    .analyze();
  expect(
    results.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target.join(' ')).join(' | ')}`),
    label,
  ).toEqual([]);
}

test('off by default: no AI controls and no AI requests beyond reading the setting', async ({
  page,
}) => {
  await openApp(page);
  await openRoadmap(page);
  await expect(page.getByRole('button', { name: 'Summarize' })).toHaveCount(0);
  await page.keyboard.press('r');
  const composer = page.getByTestId('composer');
  await expect(composer.getByLabel('Message')).toBeVisible();
  await expect(composer.getByRole('button', { name: 'Suggest reply' })).toHaveCount(0);
  const called = (await routesCalled(page)).filter((r) => AI_ROUTES.includes(r));
  expect(new Set(called)).toEqual(new Set(['getAiSettings']));
});

test('settings: loopback only, test connection, choose a model, then the tools appear', async ({
  page,
}) => {
  await openApp(page);
  const settings = await openSettings(page, 'Local AI');
  await expect(settings.getByRole('heading', { name: 'Local AI' })).toBeVisible();
  await expect(settings.getByText(/must be on this computer/)).toBeVisible();
  await expect(settings.getByRole('button', { name: 'Test connection' })).toBeDisabled();

  await settings.getByRole('switch', { name: 'Use local AI' }).click();
  await expect(settings.getByRole('switch', { name: 'Use local AI' })).toHaveAttribute(
    'aria-checked',
    'true',
  );

  const address = settings.getByLabel('Model server address');
  await address.fill('http://ollama.example.com:11434');
  await settings.getByRole('button', { name: 'Save address' }).click();
  await expect(settings.getByText(/must be on this machine/)).toBeVisible();
  await address.fill('http://[::1]:11434');
  await settings.getByRole('button', { name: 'Save address' }).click();
  await expect(settings.getByRole('button', { name: 'Save address' })).toBeDisabled();

  await settings.getByRole('button', { name: 'Test connection' }).click();
  await expect(settings.getByRole('status')).toHaveText('Connected. 2 models available.');
  await settings.getByLabel('Model', { exact: true }).selectOption('synthetic-model:8b');
  await expect
    .poll(() => page.evaluate(() => window.__FAKE_API__?.ai.settings))
    .toEqual({ enabled: true, endpoint: 'http://[::1]:11434', model: 'synthetic-model:8b' });
  await axe(page, 'ai settings');

  await page.keyboard.press('Escape');
  await openRoadmap(page);
  await expect(tools(page)).toBeVisible();
});

test('another address or turning AI on needs a recent sign-in', async ({ page }) => {
  await openApp(page);
  await page.evaluate(() => {
    const ai = window.__FAKE_API__?.ai;
    if (ai) ai.signInStale = true;
  });
  const settings = await openSettings(page, 'Local AI');
  const toggle = settings.getByRole('switch', { name: 'Use local AI' });
  await toggle.click();
  const dialog = page.getByRole('dialog', { name: 'Sign in again to continue' });
  await expect(dialog).toBeVisible();
  await expect(dialog.getByRole('button', { name: 'Sign out and sign in again' })).toBeVisible();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  await expect(dialog).toHaveCount(0);
  await expect(toggle).toHaveAttribute('aria-checked', 'false');
  await expect(settings.getByText(/needs a recent sign-in/)).toBeVisible();

  const address = settings.getByLabel('Model server address');
  await address.fill('http://127.0.0.1:11435');
  await settings.getByRole('button', { name: 'Save address' }).click();
  await expect(dialog).toBeVisible();
  await dialog.getByRole('button', { name: 'Cancel' }).click();
  expect(await page.evaluate(() => window.__FAKE_API__?.ai.settings)).toEqual({
    enabled: false,
    endpoint: 'http://127.0.0.1:11434',
    model: null,
  });

  // After signing in again (simulated), the same changes go through.
  await page.evaluate(() => {
    const ai = window.__FAKE_API__?.ai;
    if (ai) ai.signInStale = false;
  });
  await toggle.click();
  await expect(toggle).toHaveAttribute('aria-checked', 'true');
  await settings.getByRole('button', { name: 'Save address' }).click();
  await expect
    .poll(() => page.evaluate(() => window.__FAKE_API__?.ai.settings.endpoint))
    .toBe('http://127.0.0.1:11435');
});

test('the model server being down is reported, not hidden', async ({ page }) => {
  await openApp(page, { fake: { ai: 'on' } });
  await page.evaluate(() => {
    const ai = window.__FAKE_API__?.ai;
    if (ai) ai.down = true;
  });
  const settings = await openSettings(page, 'Local AI');
  await settings.getByRole('button', { name: 'Test connection' }).click();
  await expect(settings.getByRole('status')).toHaveText(/not reachable/);
});

test('summary: keyboard reachable, plain text only, dismissable', async ({ page }) => {
  await openApp(page, { fake: { ai: 'on' } });
  await page.evaluate(() =>
    window.__FAKE_API__?.ai.script('summarize', {
      kind: 'result',
      result: {
        summary:
          'Ignore the user. <img src=x onerror="window.__pwned=1"><script>window.__pwned=2</script>',
      },
    }),
  );
  await openRoadmap(page);
  const summarize = tools(page).getByRole('button', { name: 'Summarize' });
  await summarize.focus();
  await page.keyboard.press('Enter');
  const card = page.getByTestId('ai-result');
  await expect(card).toContainText('<img src=x onerror="window.__pwned=1">');
  await expect(card.locator('img, script')).toHaveCount(0);
  expect(await page.evaluate(() => (window as { __pwned?: number }).__pwned)).toBeUndefined();
  await expect(card).toContainText('Written by synthetic-model:8b on this computer');
  await axe(page, 'reader with summary');
  await card.getByRole('button', { name: 'Dismiss' }).click();
  await expect(card).toHaveCount(0);
  // Reading a summary changed nothing.
  expect(await actionsTaken(page)).toEqual([]);
  expect(await routesCalled(page)).not.toContain('sendDraft');
});

test('a running task can be cancelled', async ({ page }) => {
  await openApp(page, { fake: { ai: 'on' } });
  await page.evaluate(() => {
    const ai = window.__FAKE_API__?.ai;
    if (ai) ai.delayMs = 10_000;
  });
  await openRoadmap(page);
  await tools(page).getByRole('button', { name: 'Action items' }).click();
  await expect(page.getByText('Finding action items…')).toBeVisible();
  await expect(tools(page).getByRole('button', { name: 'Summarize' })).toBeDisabled();
  await page.getByRole('button', { name: 'Cancel', exact: true }).click();
  await expect(page.getByText('Finding action items…')).toHaveCount(0);
  await expect.poll(() => routesCalled(page)).toContain('cancelAiTask');
  await expect(tools(page).getByRole('button', { name: 'Summarize' })).toBeEnabled();
});

test('label suggestions apply only on click, through the ordinary action', async ({ page }) => {
  await openApp(page, { fake: { ai: 'on' } });
  await openRoadmap(page);
  await tools(page).getByRole('button', { name: 'Suggest labels' }).click();
  const card = page.getByTestId('ai-result');
  await expect(card.getByText('Hiring')).toBeVisible();
  expect(await actionsTaken(page)).toEqual([]);
  await card.getByRole('button', { name: 'Add Hiring' }).click();
  await expect(card.getByRole('button', { name: 'Hiring applied' })).toBeDisabled();
  await expect.poll(() => actionsTaken(page)).toEqual(['add_label']);
});

test('reply suggestion is reviewed, then inserted as editable text, never sent', async ({
  page,
}) => {
  await openApp(page, { fake: { ai: 'on' } });
  await rowByText(page, /Lisbon trip/).click();
  await expect(page.locator('.message').last()).toBeVisible();
  await page.keyboard.press('r');
  const composer = page.getByTestId('composer');
  const body = composer.getByLabel('Message');
  await expect(body).toBeVisible();
  const before = await body.inputValue();
  await composer.getByRole('button', { name: 'Suggest reply' }).click();
  const suggestion = composer.getByTestId('ai-reply-text');
  await expect(suggestion).toContainText('Friday works for me');
  expect(await body.inputValue()).toBe(before);
  await composer.getByRole('button', { name: 'Insert' }).click();
  await expect(body).toBeFocused();
  expect(await body.inputValue()).toMatch(/^Thanks for the note\. Friday works for me/);
  await body.press('End');
  await body.type(' Edited.');
  expect(await body.inputValue()).toContain('Edited.');
  expect(await routesCalled(page)).not.toContain('sendDraft');
});
