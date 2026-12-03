import AxeBuilder from '@axe-core/playwright';
import { expect, type Locator, type Page, test } from '@playwright/test';
import { installShell, list, openApp } from './helpers';

/**
 * Phones, foldables and tablets, decided by width and input capabilities
 * only: single pane with a full-screen reader below 600px, list and
 * conversation side by side up to 980px, three panes above. Touch gets swipe
 * actions with the same actions on keys and visible buttons; layout changes
 * (rotation, unfolding, window resizes) keep the selection, the list
 * position and an open message.
 */

const PHONE = { width: 360, height: 780 };
const FOLDABLE = { width: 673, height: 841 };
const TABLET_PORTRAIT = { width: 820, height: 1180 };
const TABLET_LANDSCAPE = { width: 1180, height: 820 };

const panes = (page: Page) => ({
  sidebar: page.getByRole('navigation', { name: 'Mailboxes' }),
  list: page.getByRole('region', { name: 'Conversation list' }),
  reader: page.getByRole('region', { name: 'Conversation', exact: true }),
});

const toast = (page: Page, text: string | RegExp) =>
  page.getByTestId('toast').filter({ hasText: text });

const noSideScroll = (page: Page) =>
  page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);

/** A sideways finger drag on a row, as pointer events (`pointerType: 'touch'`). */
async function swipe(row: Locator, dx: number, pointerType: 'touch' | 'mouse' = 'touch') {
  const box = await row.boundingBox();
  if (!box) throw new Error('row not visible');
  const x = box.x + box.width / 2;
  const y = box.y + box.height / 2;
  const base = { pointerId: 41, pointerType, isPrimary: true, bubbles: true, button: 0 };
  await row.dispatchEvent('pointerdown', { ...base, clientX: x, clientY: y, buttons: 1 });
  const steps = 8;
  for (let i = 1; i <= steps; i += 1)
    await row.dispatchEvent('pointermove', {
      ...base,
      clientX: x + (dx * i) / steps,
      clientY: y + i * 0.5,
      buttons: 1,
    });
  await row.dispatchEvent('pointerup', { ...base, clientX: x + dx, clientY: y + 4, buttons: 0 });
}

/** The option in the middle of the visible list. */
async function middleRow(page: Page): Promise<Locator> {
  const id = await page.evaluate(() => {
    const box = document.querySelector('.list-scroll')?.getBoundingClientRect();
    if (!box) return '';
    const el = document.elementFromPoint(box.left + box.width / 2, box.top + box.height / 2);
    return el?.closest('[role="option"]')?.id ?? '';
  });
  expect(id).not.toBe('');
  return page.locator(`#${id}`);
}

const listScrollTop = (page: Page) =>
  page.evaluate(() => document.querySelector('.list-scroll')?.scrollTop ?? -1);

test.describe('phone', () => {
  test.use({ viewport: PHONE, hasTouch: true });

  test('single pane: full-screen conversation with back, thumb-reach actions, list position kept', async ({
    page,
  }) => {
    await openApp(page);
    const p = panes(page);
    await expect(p.sidebar).toBeHidden();
    await expect(p.reader).toBeHidden();
    // Compose is in reach without the drawer.
    const fab = page.getByRole('button', { name: 'New message' });
    await expect(fab).toBeVisible();
    const fabBox = await fab.boundingBox();
    expect(fabBox?.width ?? 0).toBeGreaterThanOrEqual(44);
    expect(fabBox?.height ?? 0).toBeGreaterThanOrEqual(44);
    expect((fabBox?.y ?? 0) + (fabBox?.height ?? 0)).toBeLessThanOrEqual(PHONE.height);

    await page.evaluate(() => {
      const s = document.querySelector('.list-scroll');
      if (s) s.scrollTop = 600;
    });
    await expect.poll(() => listScrollTop(page)).toBe(600);
    const row = await middleRow(page);
    const subject = (await row.locator('.row__subject').textContent())?.trim() ?? '';
    await row.click();
    await expect(p.reader).toBeVisible();
    await expect(p.list).toBeHidden();
    // Focus goes to the conversation's subject (announced, and Tab continues from there).
    await expect(page.locator('#reader-subject')).toBeFocused();
    await expect(page.locator('#reader-subject')).toContainText(subject);

    const bar = page.getByRole('toolbar', { name: 'Conversation actions' });
    await expect(bar).toBeVisible();
    for (const b of await bar.getByRole('button').all()) {
      const box = await b.boundingBox();
      expect(box?.width ?? 0).toBeGreaterThanOrEqual(44);
      expect(box?.height ?? 0).toBeGreaterThanOrEqual(44);
      expect((box?.y ?? 0) + (box?.height ?? 0)).toBeLessThanOrEqual(PHONE.height);
    }
    await expect(bar.getByRole('button', { name: 'Reply' })).toBeVisible();
    expect(await noSideScroll(page)).toBe(true);

    await page.getByRole('button', { name: 'Back to list' }).click();
    await expect(p.list).toBeVisible();
    await expect(p.reader).toBeHidden();
    await expect.poll(() => listScrollTop(page)).toBe(600);
    await expect(list(page)).toBeFocused();
    await expect(page.locator('.row.is-active')).toHaveCount(1);
  });

  test('swipe: long left is Done, long right toggles read, mouse drags do nothing', async ({
    page,
  }) => {
    await openApp(page);
    const first = list(page).getByRole('option').first();
    const firstId = await first.getAttribute('id');
    await swipe(first, -260);
    await expect(toast(page, 'Marked done')).toBeVisible();
    await expect(page.locator(`#${firstId}`)).toHaveCount(0);

    const unread = list(page).locator('.row.is-unread').first();
    const unreadId = await unread.getAttribute('id');
    await swipe(page.locator(`#${unreadId}`), 260);
    // A quick toggle: no toast, the row just changes.
    await expect(page.locator(`#${unreadId}`)).not.toHaveClass(/is-unread/);
    await expect(page.locator(`#${unreadId}`)).not.toHaveAttribute('data-swipe', /./);

    // A mouse drag is a text selection or nothing, never a swipe.
    const other = list(page).getByRole('option').nth(2);
    const otherId = await other.getAttribute('id');
    await swipe(other, -260, 'mouse');
    await expect(page.locator(`#${otherId}`)).toBeVisible();
    await expect(page.locator(`#${otherId}`)).not.toHaveAttribute('data-swipe', /./);
    await expect(toast(page, 'Marked done')).toHaveCount(1);
  });

  test('swipe: a short swipe holds buttons open; a tap elsewhere closes them', async ({ page }) => {
    await openApp(page);
    const row = list(page).getByRole('option').first();
    await swipe(row, -110);
    // The tray is a touch convenience hidden from assistive technology (the
    // same actions are keys, menu items and reader buttons), so find it by text.
    const tray = page.locator('.swipe-tray--trailing');
    await expect(tray).toBeVisible();
    await expect(tray).toHaveAttribute('aria-hidden', 'true');
    await expect(tray.locator('button', { hasText: 'Snooze' })).toBeVisible();
    await expect(tray.locator('button', { hasText: 'Done' })).toBeVisible();
    // Nothing happened yet, and the row did not open.
    await expect(page.getByTestId('toast')).toHaveCount(0);
    await expect(panes(page).reader).toBeHidden();

    await tray.locator('button', { hasText: 'Snooze' }).click();
    const picker = page.getByRole('listbox', { name: 'Snooze until' });
    await expect(picker).toBeVisible();
    await page.keyboard.press('Escape');
    await expect(picker).toBeHidden();
    await expect(tray).toHaveCount(0);

    await swipe(row, 110);
    await expect(page.locator('.swipe-tray--leading')).toBeVisible();
    // A touch outside the row closes it; nothing is opened.
    await page.locator('.list-header, .list-pane header').first().tap();
    await expect(page.locator('.swipe-tray')).toHaveCount(0);
    await expect(panes(page).reader).toBeHidden();
  });

  test('swipe actions are also keys: E (Done), U (read), H (Snooze)', async ({ page }) => {
    await openApp(page);
    await list(page).focus();
    const active = page.locator('.row.is-active');
    await expect(active).toHaveCount(1);
    const id = await active.getAttribute('id');
    await page.keyboard.press('e');
    await expect(toast(page, 'Marked done')).toBeVisible();
    await expect(page.locator(`#${id}`)).toHaveCount(0);

    // The cursor rests until the next move, as on a wide screen.
    await page.keyboard.press('j');
    const next = page.locator('.row.is-active');
    await expect(next).toHaveCount(1);
    const nextId = await next.getAttribute('id');
    const wasUnread = /is-unread/.test((await next.getAttribute('class')) ?? '');
    await page.keyboard.press('u');
    if (wasUnread) await expect(page.locator(`#${nextId}`)).not.toHaveClass(/is-unread/);
    else await expect(page.locator(`#${nextId}`)).toHaveClass(/is-unread/);

    await page.keyboard.press('h');
    await expect(page.getByRole('listbox', { name: 'Snooze until' })).toBeVisible();
    await page.keyboard.press('Escape');
  });

  test('a tap leaves no hover-only controls behind', async ({ page }) => {
    await page.setViewportSize(TABLET_PORTRAIT);
    await openApp(page);
    const row = list(page).getByRole('option').nth(1);
    await row.tap();
    await expect(page.locator('html')).toHaveAttribute('data-input', 'touch');
    await expect(row.locator('.row__actions')).toBeHidden();
  });

  test('axe at phone width, list and conversation', async ({ page }) => {
    await openApp(page);
    const scan = async (label: string) => {
      const r = await new AxeBuilder({ page })
        .withTags(['wcag2a', 'wcag2aa', 'wcag21a', 'wcag21aa', 'wcag22aa'])
        .exclude('[data-testid="mail-frame"]')
        .analyze();
      expect(
        r.violations.map((v) => `${v.id}: ${v.nodes.length}`),
        label,
      ).toEqual([]);
    };
    await scan('list');
    await list(page).getByRole('option').first().click();
    await expect(page.locator('#reader-subject')).toBeVisible();
    await page.waitForTimeout(500);
    await scan('conversation');
  });
});

test.describe('foldable, unfolded', () => {
  test.use({ viewport: FOLDABLE, hasTouch: true });

  test('list and conversation side by side; the navigation is a drawer with focus inside', async ({
    page,
  }) => {
    await openApp(page);
    const p = panes(page);
    await list(page).getByRole('option').nth(1).click();
    await expect(p.list).toBeVisible();
    await expect(p.reader).toBeVisible();
    await expect(p.sidebar).toBeHidden();
    expect(await noSideScroll(page)).toBe(true);

    const opener = page.getByRole('button', { name: 'Show sidebar' });
    await opener.focus();
    await page.keyboard.press('Enter');
    await expect(p.sidebar).toBeVisible();
    await expect
      .poll(() =>
        page.evaluate(
          () => !!document.activeElement?.closest('nav[aria-label="Mailboxes"], .sidebar'),
        ),
      )
      .toBe(true);
    await page.keyboard.press('Escape');
    await expect(p.sidebar).toBeHidden();
    await expect(opener).toBeFocused();
  });
});

test('tablet rotation keeps the open conversation, the selection and the panes right', async ({
  page,
}) => {
  await page.setViewportSize(TABLET_PORTRAIT);
  await openApp(page);
  const p = panes(page);
  const row = list(page).getByRole('option').nth(2);
  const id = await row.getAttribute('id');
  await row.click();
  const subject = (await page.locator('#reader-subject').textContent()) ?? '';
  await expect(p.sidebar).toBeHidden();

  await page.setViewportSize(TABLET_LANDSCAPE);
  await expect(p.sidebar).toBeVisible();
  await expect(p.reader).toBeVisible();
  await expect(page.locator('#reader-subject')).toHaveText(subject);
  await expect(page.locator(`#${id}`)).toHaveAttribute('aria-selected', 'true');

  // Narrower than a phone in portrait and back: still the same conversation.
  await page.setViewportSize(PHONE);
  await expect(p.reader).toBeVisible();
  await expect(page.locator('#reader-subject')).toHaveText(subject);
  await page.setViewportSize(TABLET_PORTRAIT);
  await expect(p.list).toBeVisible();
  await expect(page.locator(`#${id}`)).toHaveAttribute('aria-selected', 'true');
  expect(await noSideScroll(page)).toBe(true);
});

test('a message being written survives every layout change, with Send in view', async ({
  page,
}) => {
  await openApp(page);
  await page.keyboard.press('c');
  const composer = page.getByTestId('composer');
  await expect(composer).toBeVisible();
  await composer.getByRole('combobox', { name: 'To' }).fill('noa@example.org');
  await composer.getByRole('combobox', { name: 'To' }).press('Enter');
  await composer.getByLabel('Subject').fill('Layout check');
  const body = composer.getByRole('textbox', { name: 'Message' });
  await body.click();
  await body.pressSequentially('Written on a wide window. ');

  for (const size of [PHONE, FOLDABLE, TABLET_PORTRAIT, TABLET_LANDSCAPE, PHONE]) {
    await page.setViewportSize(size);
    await expect(composer).toBeVisible();
    await expect(composer.getByLabel('Subject')).toHaveValue('Layout check');
    await expect(body).toHaveValue(/Written on a wide window\./);
    await expect(composer.locator('.rchip')).toHaveCount(1);
    const send = composer.getByRole('button', { name: /^Send/ }).first();
    await expect(send).toBeInViewport();
    expect(await noSideScroll(page)).toBe(true);
  }
  await body.pressSequentially('And on a phone.');
  await expect(body).toHaveValue(/wide window\. And on a phone\./);
});

test('offline while writing: the composer says the message isn’t saved yet and keeps it', async ({
  page,
}) => {
  await page.setViewportSize(FOLDABLE);
  await openApp(page);
  await page.keyboard.press('c');
  const composer = page.getByTestId('composer');
  const body = composer.getByRole('textbox', { name: 'Message' });
  await body.click();
  await page.evaluate(() => {
    const api = window.__FAKE_API__;
    api?.failNext('createDraft', 'http', 50);
    api?.failNext('updateDraft', 'http', 50);
    api?.setEventsDown(true);
  });
  await body.pressSequentially('Typed while the server is away.');
  await expect(composer.getByText(/this message isn’t saved yet/)).toBeVisible({
    timeout: 15_000,
  });
  await page.setViewportSize(PHONE);
  await expect(body).toHaveValue(/Typed while the server is away\.$/);
  await page.evaluate(() => {
    const api = window.__FAKE_API__;
    api?.failNext('createDraft', 'http', 0);
    api?.failNext('updateDraft', 'http', 0);
    api?.setEventsDown(false);
  });
  await expect(composer.getByText(/this message isn’t saved yet/)).toHaveCount(0, {
    timeout: 20_000,
  });
  await expect(body).toHaveValue(/Typed while the server is away\.$/);
});

test('the install guide is in Settings in a browser, and not in the desktop app', async ({
  page,
}) => {
  await installShell(page);
  await openApp(page);
  await page.keyboard.press('ControlOrMeta+,');
  const settings = page.getByRole('dialog', { name: 'Settings' });
  await expect(settings).toBeVisible();
  await expect(
    settings.getByRole('navigation').getByRole('button', { name: 'Install on your devices' }),
  ).toHaveCount(0);
});
