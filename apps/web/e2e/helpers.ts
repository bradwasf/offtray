import { expect, type Page } from '@playwright/test';

export interface AppOptions {
  scenario?: 'default' | 'empty' | 'hostile' | 'large';
  theme?: 'dark' | 'light' | 'oled' | 'system';
  density?: 'comfortable' | 'compact';
  undoSend?: number;
  latency?: number;
}

/** Opens the app on the fake API. All URL parameters configure the fake only. */
export async function openApp(page: Page, opts: AppOptions = {}): Promise<void> {
  const params = new URLSearchParams();
  params.set('fake.latency', String(opts.latency ?? 15));
  if (opts.scenario) params.set('fake.scenario', opts.scenario);
  if (opts.theme) params.set('fake.theme', opts.theme);
  if (opts.density) params.set('fake.density', opts.density);
  if (opts.undoSend !== undefined) params.set('fake.undoSend', String(opts.undoSend));
  await page.goto(`/?${params.toString()}`);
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
