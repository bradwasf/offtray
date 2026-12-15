/** Small helpers for driving the real UI. */
import { expect, type Locator, type Page } from '@playwright/test';
import type { Api } from './api';
import { conversationList } from './fixtures';

export const sidebar = (page: Page) => page.getByRole('navigation', { name: 'Mailboxes' });

const VIEW_LABEL: Record<string, string> = {
  inbox: 'Inbox',
  unread: 'Unread',
  pinned: 'Pinned',
  snoozed: 'Snoozed',
  done: 'Done',
  drafts: 'Drafts',
  scheduled: 'Scheduled',
  sent: 'Sent',
  junk: 'Junk',
  trash: 'Trash',
  all: 'All Mail',
};

/** Opens a unified view from the sidebar (expanding "More" when needed). */
export async function openView(page: Page, view: keyof typeof VIEW_LABEL): Promise<void> {
  const nav = sidebar(page).getByRole('list', { name: 'Views' });
  const label = VIEW_LABEL[view] ?? view;
  const button = nav.getByRole('button', { name: new RegExp(`^${label}(\\s|$)`) });
  // Optional views (Scheduled, Priority) appear once they have items.
  if (view !== 'scheduled' && (await button.count()) === 0)
    await nav.getByRole('button', { name: /^More/ }).click();
  await expect(button).toBeVisible();
  await button.click();
  await expect(page.locator('.list-header__title')).toContainText(label);
}

/** Opens one mailbox of an account from the sidebar tree. */
export async function openMailbox(page: Page, account: string, mailbox: string): Promise<void> {
  const nav = sidebar(page);
  const toggle = nav.getByRole('button', { name: `Expand ${account} folders` });
  if (await toggle.count()) await toggle.click();
  const group = nav
    .locator('.account-group')
    .filter({ has: page.getByTitle(/@/) })
    .filter({
      hasText: account,
    });
  await group
    .getByRole('button', { name: new RegExp(`^${mailbox}(\\s|$)`) })
    .first()
    .click();
}

/**
 * Every conversation id the virtualized list shows, scrolling to the end
 * (which also exercises the cursor pagination of the infinite scroll).
 */
export async function collectListIds(page: Page): Promise<string[]> {
  const list = conversationList(page);
  await expect(page.locator('.list-pane [aria-busy="true"]')).toHaveCount(0);
  const seen = new Set<string>();
  for (let i = 0; i < 600; i++) {
    const state = await list.evaluate((el) => {
      const ids = [...el.querySelectorAll('[role="option"][data-id]')].map(
        (e) => e.getAttribute('data-id') ?? '',
      );
      const sizes = [...el.querySelectorAll('[role="option"][aria-setsize]')].map((e) =>
        Number(e.getAttribute('aria-setsize')),
      );
      let s: Element | null = el;
      while (s && s.scrollHeight <= s.clientHeight + 1) s = s.parentElement;
      const loader = el.querySelector('.list-loader') !== null;
      if (s) s.scrollTop += s.clientHeight * 0.7;
      return { ids, setSize: sizes[0] ?? 0, loader, empty: ids.length === 0 };
    });
    for (const id of state.ids) if (id) seen.add(id);
    if (state.empty && !state.loader) return [];
    // Complete: the server said there is no next page and every row was seen.
    if (!state.loader && state.setSize >= 0 && seen.size >= state.setSize) break;
    await page.waitForTimeout(state.loader ? 80 : 30);
  }
  return [...seen];
}

/** Every conversation id of a list query, paged through the API (cursor pagination). */
export async function apiListIds(
  api: Api,
  query: Record<string, string | number | boolean | undefined>,
): Promise<string[]> {
  const ids: string[] = [];
  let cursor: string | undefined;
  for (let i = 0; i < 100; i++) {
    const page = await api.call('listConversations', { query: { ...query, limit: 37, cursor } });
    ids.push(...page.items.map((c) => c.id));
    if (!page.nextCursor) break;
    cursor = page.nextCursor;
  }
  return ids;
}

export const sorted = (a: string[]) => [...a].sort();

/** The row of a conversation by id. */
export const rowById = (page: Page, id: string): Locator =>
  conversationList(page).locator(`[role="option"][data-id="${id}"]`);

/** Opens a conversation by id: scrolls the list to it and clicks it. */
export async function openConversation(page: Page, id: string): Promise<void> {
  const row = rowById(page, id);
  // A restored row can reappear above us when the cached inbox refreshes.
  // Wait for each page and wrap to the top instead of staying at the bottom.
  const list = conversationList(page);
  await expect
    .poll(
      async () => {
        if (await row.count()) return true;
        await list.evaluate((el) => {
          if (el.getAttribute('aria-busy') === 'true') return;
          const bottom = el.scrollTop + el.clientHeight >= el.scrollHeight - 1;
          el.scrollTop = bottom ? 0 : el.scrollTop + el.clientHeight * 0.8;
        });
        return false;
      },
      { timeout: 15_000, intervals: [50, 100, 150] },
    )
    .toBe(true);
  await row.scrollIntoViewIfNeeded();
  await row.click();
  await expect(page.locator('article.reader h2#reader-subject')).toBeVisible();
}

export const reader = (page: Page) => page.getByRole('region', { name: /conversation|reader/i });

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

/** The explanation shown where passkeys cannot be created without the API. */
export const NO_PASSKEY_API_TEXT = 'This window can’t create passkeys';
