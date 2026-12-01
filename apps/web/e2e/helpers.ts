import { expect, type Locator, type Page } from '@playwright/test';

export interface AppOptions {
  scenario?: 'default' | 'empty' | 'hostile' | 'large';
  theme?: 'dark' | 'light' | 'oled' | 'system';
  density?: 'comfortable' | 'compact';
  undoSend?: number;
  latency?: number;
  /** Any other `fake.*` parameter, without the prefix. */
  fake?: Record<string, string | number>;
}

/** URL for the app on the fake API. All URL parameters configure the fake only. */
export function fakeUrl(opts: AppOptions = {}, origin = ''): string {
  const params = new URLSearchParams();
  params.set('fake.latency', String(opts.latency ?? 15));
  if (opts.scenario) params.set('fake.scenario', opts.scenario);
  if (opts.theme) params.set('fake.theme', opts.theme);
  if (opts.density) params.set('fake.density', opts.density);
  if (opts.undoSend !== undefined) params.set('fake.undoSend', String(opts.undoSend));
  for (const [k, v] of Object.entries(opts.fake ?? {})) params.set(`fake.${k}`, String(v));
  return `${origin}/?${params.toString()}`;
}

/** Opens the signed-in app on the fake API and waits for the inbox. */
export async function openApp(page: Page, opts: AppOptions = {}): Promise<void> {
  await page.goto(fakeUrl(opts));
  // Preferences applied (theme, accent, density) before anything is measured.
  await page
    .locator('html[data-theme-pref]')
    .waitFor({ state: 'attached' })
    .catch(() => undefined);
  if (opts.scenario !== 'empty') {
    const listbox = page.getByRole('listbox', { name: /conversations/i });
    await expect(listbox).toBeVisible();
    await expect(listbox.getByRole('option').first()).toBeVisible();
  }
}

export const list = (page: Page) => page.getByRole('listbox', { name: /conversations/i });
export const rowByText = (page: Page, text: string | RegExp) =>
  list(page).getByRole('option', { name: text });

/** Installs a recording desktop-shell bridge before the page loads. Read it with `shellMessages`. */
export async function installShell(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const posted: unknown[] = [];
    (window as unknown as { __shellPosted: unknown[] }).__shellPosted = posted;
    (window as unknown as { __OFFTRAY_SHELL__: unknown }).__OFFTRAY_SHELL__ = {
      platform: 'macos',
      version: '0.1.0-test',
      post: (m: unknown) => posted.push(m),
    };
  });
}

export const shellMessages = (page: Page) =>
  page.evaluate(() => (window as unknown as { __shellPosted?: unknown[] }).__shellPosted ?? []);

/** Opens Settings at a section from the sidebar. */
export async function openSettings(page: Page, section: string) {
  await page.keyboard.press('ControlOrMeta+,');
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings).toBeVisible();
  await settings.getByRole('navigation').getByRole('button', { name: section }).click();
  return settings;
}

/** Everything this app keeps in browser storage (must never include codes or mail). */
export const storageSnapshot = (page: Page) =>
  page.evaluate(() => ({
    local: Object.fromEntries(Object.entries(localStorage)),
    session: Object.fromEntries(Object.entries(sessionStorage)),
  }));

/**
 * Puts the caret at the start of a text area (above the signature). Done
 * directly: the key chord for "start of text" differs between platforms.
 */
export const caretToStart = (textarea: Locator) =>
  textarea.evaluate((el: HTMLTextAreaElement) => {
    el.focus();
    el.setSelectionRange(0, 0);
  });

/**
 * Whether this browser has the WebAuthn API at all. Playwright's WebKit on
 * Linux does not, and the UI then says so instead of explaining the address.
 */
export const hasPasskeyApi = (page: Page) =>
  page.evaluate(
    () =>
      typeof window.PublicKeyCredential === 'function' &&
      typeof navigator.credentials?.create === 'function',
  );
