import { join } from 'node:path';
import type { Locator, Page } from '@playwright/test';
import type { Api } from '../support/api';
import { conversationBySubject, detail, listAll } from '../support/data';
import { expect, secondDevice, test } from '../support/fixtures';
import { FIXTURES_DIR } from '../support/paths';
import { openConversation, openView, sidebar } from '../support/ui';

/** Stored on this server; with provider drafts also at the provider (ADR 0023). */
const SAVED = /^(Saved to |Draft saved on this server)/;

const composer = (page: Page): Locator =>
  page.locator('[role="dialog"].composer, [role="dialog"]:has(.composer__head)').first();

async function newMessage(page: Page, to: string, subject: string, body: string) {
  await sidebar(page)
    .getByRole('button', { name: /^New message/ })
    .click();
  const c = composer(page);
  await expect(c).toBeVisible();
  await c.getByRole('combobox', { name: 'To' }).fill(to);
  await c.getByRole('combobox', { name: 'To' }).press('Enter');
  await c.getByLabel('Subject').fill(subject);
  await c.getByRole('textbox', { name: 'Message' }).fill(body);
  await expect(c.getByRole('status')).toHaveText(SAVED, { timeout: 15_000 });
  return c;
}

async function draftBySubject(api: Api, subject: string) {
  const drafts = (await api.call('listDrafts')).items;
  return drafts.find((d) => d.subject === subject) ?? null;
}

/** Waits until a sent message with this subject is in the Sent view. */
async function inSent(api: Api, subject: string) {
  await expect
    .poll(async () => (await listAll(api, { view: 'sent' })).some((c) => c.subject === subject), {
      timeout: 20_000,
    })
    .toBe(true);
}

test.describe('compose and send through the real engine', () => {
  test.beforeEach(async ({ owner }) => {
    // A short Undo Send window keeps the test quick (persisted preference).
    await owner.api.call('updatePreferences', { body: { undoSendSeconds: 3 } });
  });

  test('new message: autosave, Undo Send restores the draft, then it is sent', async ({
    app,
    owner,
  }) => {
    const subject = `E2E new ${Date.now()}`;
    const c = await newMessage(app, 'friend@example.org', subject, 'Hello from the suite.');
    // Autosaved on the server.
    await expect
      .poll(async () => (await draftBySubject(owner.api, subject))?.bodyText)
      .toBe('Hello from the suite.');
    await c.getByRole('button', { name: /^Send/ }).click();
    await expect(c).toBeHidden();
    // Undo inside the window: the draft comes back, nothing is sent.
    await app
      .getByRole('region', { name: 'Notifications' })
      .getByRole('button', { name: /Undo/ })
      .click();
    await expect.poll(async () => (await draftBySubject(owner.api, subject)) !== null).toBe(true);
    const outbox = (await owner.api.call('listOutbox')).items;
    expect(outbox.some((i) => i.subject === subject && i.status !== 'cancelled')).toBe(false);

    // Send again from the restored draft (it is listed under Drafts).
    await openView(app, 'drafts');
    await app
      .getByRole('list', { name: 'Drafts' })
      .getByRole('button', { name: new RegExp(subject) })
      .click();
    const again = composer(app);
    await expect(again.getByLabel('Subject')).toHaveValue(subject);
    await again.getByRole('button', { name: /^Send/ }).click();
    await inSent(owner.api, subject);
    expect(await draftBySubject(owner.api, subject)).toBeNull();
    await expect
      .poll(
        async () =>
          (await owner.api.call('listOutbox')).items.filter((i) => i.subject === subject).length,
      )
      .toBe(0);
  });

  test('reply, reply all and forward land in Sent and in the thread', async ({ app, owner }) => {
    const multi = (await listAll(owner.api, { view: 'inbox' })).find(
      (c) => c.participants.length > 1 && c.messageCount > 1,
    );
    if (!multi) throw new Error('no multi-party conversation');
    const threadSize = async () =>
      (await detail(owner.api, multi.id)).messages.filter((m) => !m.isDraft).length;
    const before = await threadSize();
    await openView(app, 'all');
    await openConversation(app, multi.id);
    const reader = app.locator('article.reader');

    for (const [button, kind, extra] of [
      [reader.getByRole('button', { name: /^Reply to/ }), 'reply', 'Reply text'],
      [reader.getByRole('button', { name: 'Reply all' }), 'reply_all', 'Reply-all text'],
    ] as const) {
      // The reply bar moves as expanded messages finish loading.
      await expect(reader.locator('.message__body').last()).toBeVisible();
      await expect(reader.locator('[aria-busy="true"]')).toHaveCount(0);
      await button.click();
      const c = composer(app);
      await expect(c.getByLabel('Subject')).toHaveValue(/^Re: /);
      await c.getByRole('textbox', { name: 'Message' }).fill(extra);
      await expect(c.getByRole('status')).toHaveText(SAVED, { timeout: 15_000 });
      const d = (await owner.api.call('listDrafts')).items.find((x) =>
        x.bodyText.startsWith(extra),
      );
      expect(d?.kind).toBe(kind);
      expect(d?.to.length).toBeGreaterThan(0);
      await c.getByRole('button', { name: /^Send/ }).click();
      await expect(c).toBeHidden();
    }
    // Synced drafts can appear in this thread during the Undo Send window.
    await expect.poll(threadSize, { timeout: 20_000 }).toBe(before + 2);

    await reader.getByRole('button', { name: 'Forward' }).click();
    const f = composer(app);
    await expect(f.getByLabel('Subject')).toHaveValue(/^Fwd?: /i);
    const to = f.getByRole('combobox', { name: 'To' });
    await expect(to).toBeFocused();
    await to.fill('colleague@example.org');
    await to.press('Enter');
    await expect(f.getByRole('button', { name: 'Remove colleague@example.org' })).toBeVisible();
    const subject = await f.getByLabel('Subject').inputValue();
    await expect(f.getByRole('status')).toHaveText(SAVED, { timeout: 15_000 });
    await f.getByRole('button', { name: /^Send/ }).click();
    await expect(f).toBeHidden();
    await inSent(owner.api, subject);
  });

  test('recipient suggestions come from the server', async ({ app, owner }) => {
    const sample = (await listAll(owner.api, { view: 'inbox' }))[0]?.participants[0];
    if (!sample?.address) throw new Error('no participant');
    const prefix = sample.address.slice(0, 3);
    const server = await owner.api.call('suggestRecipients', { query: { q: prefix } });
    expect(server.items.length).toBeGreaterThan(0);
    await sidebar(app)
      .getByRole('button', { name: /^New message/ })
      .click();
    const c = composer(app);
    await c.getByRole('combobox', { name: 'To' }).pressSequentially(prefix, { delay: 30 });
    const list = c.getByRole('listbox', { name: 'To suggestions' });
    await expect(list.getByRole('option').first()).toBeVisible();
    await expect(list).toContainText(server.items[0]?.address ?? '');
  });

  test('attachments upload to the draft', async ({ app, owner }) => {
    const subject = `E2E attachment ${Date.now()}`;
    const c = await newMessage(app, 'friend@example.org', subject, 'See the file.');
    await c.locator('input[type="file"]').setInputFiles({
      name: 'notes.txt',
      mimeType: 'text/plain',
      buffer: Buffer.from('synthetic attachment\n'),
    });
    await expect(c.getByRole('list', { name: 'Attachments' })).toContainText('notes.txt');
    await expect
      .poll(async () =>
        (await draftBySubject(owner.api, subject))?.attachments.map((a) => a.filename),
      )
      .toEqual(['notes.txt']);
  });

  test('a revision conflict between two devices never overwrites silently', async ({
    app,
    owner,
    context,
    server,
  }) => {
    const subject = `E2E conflict ${Date.now()}`;
    const c = await newMessage(app, 'friend@example.org', subject, 'Version A');
    const draft = await draftBySubject(owner.api, subject);
    if (!draft) throw new Error('no draft');
    // Another device changes the same draft.
    const other = await secondDevice(context, server);
    try {
      const code = (await owner.api.call('createPairingCode')).code;
      await other.api.enroll(code, 'Second device');
      await other.api.call('updateDraft', {
        params: { draftId: draft.id },
        body: {
          expectedRevision: draft.revision,
          content: {
            identityId: draft.identityId,
            to: draft.to,
            cc: draft.cc,
            bcc: draft.bcc,
            subject,
            bodyText: 'Version B',
            bodyHtml: null,
          },
        },
      });
      // This device edits on its stale revision: told, not overwritten.
      await c.getByRole('textbox', { name: 'Message' }).fill('Version A, edited');
      await expect(c.getByText('This draft was changed on another device')).toBeVisible({
        timeout: 15_000,
      });
      expect((await draftBySubject(owner.api, subject))?.bodyText).toBe('Version B');
      // An explicit choice resolves it.
      await c.getByRole('button', { name: 'Keep mine' }).click();
      await expect
        .poll(async () => (await draftBySubject(owner.api, subject))?.bodyText)
        .toBe('Version A, edited');
    } finally {
      await other.context.close();
    }
  });

  test('scheduled send appears under Scheduled and can be cancelled', async ({ app, owner }) => {
    const subject = `E2E scheduled ${Date.now()}`;
    const c = await newMessage(app, 'friend@example.org', subject, 'Later.');
    await c.getByRole('button', { name: 'Schedule send' }).click();
    await app.getByRole('menuitem').first().click();
    await expect(c).toBeHidden();
    const item = await expect
      .poll(
        async () =>
          (await owner.api.call('listOutbox')).items.find((i) => i.subject === subject)?.status,
      )
      .toBe('scheduled');
    void item;
    await openView(app, 'scheduled');
    const row = app
      .getByRole('list', { name: 'Scheduled messages' })
      .getByRole('listitem')
      .filter({ hasText: subject });
    await expect(row).toBeVisible();
    await row.getByRole('button', { name: 'Cancel send' }).click();
    await expect.poll(async () => (await draftBySubject(owner.api, subject)) !== null).toBe(true);
    expect((await owner.api.call('listOutbox')).items.some((i) => i.subject === subject)).toBe(
      false,
    );
  });
});

test.describe('delivery uncertain', () => {
  test.use({ serverOptions: { demoFixture: join(FIXTURES_DIR, 'prompt-injection.json') } });

  test('the owner decides: "It was sent" or "Restore draft"; nothing is re-sent', async ({
    app,
    owner,
  }) => {
    await owner.api.call('updatePreferences', { body: { undoSendSeconds: 0 } });
    const stamp = Date.now();
    const subjects = [
      `E2E uncertain A ${stamp} [e2e:uncertain]`,
      `E2E uncertain B ${stamp} [e2e:uncertain]`,
    ];
    for (const s of subjects) {
      const c = await newMessage(app, 'friend@example.org', s, 'Maybe delivered.');
      await c.getByRole('button', { name: /^Send/ }).click();
      await expect(c).toBeHidden();
      await expect
        .poll(
          async () =>
            (await owner.api.call('listOutbox')).items.find((i) => i.subject === s)?.status,
          {
            timeout: 20_000,
          },
        )
        .toBe('unknown');
    }
    const items = (await owner.api.call('listOutbox')).items.filter((i) =>
      subjects.includes(i.subject),
    );
    for (const i of items) expect(i.actions).toEqual(['mark_sent', 'restore_draft']);
    for (const s of subjects) expect(await draftBySubject(owner.api, s)).toBeNull();

    await openView(app, 'drafts');
    const waiting = app.getByRole('list', { name: 'Messages that need a decision' });
    const [a, b] = subjects as [string, string];
    const rowA = waiting.getByRole('listitem').filter({ hasText: a });
    await expect(rowA).toContainText('Delivery uncertain');
    await rowA.getByRole('button', { name: 'It was sent' }).click();
    const rowB = waiting.getByRole('listitem').filter({ hasText: b });
    await rowB.getByRole('button', { name: 'Restore draft' }).click();
    await expect.poll(async () => (await draftBySubject(owner.api, b)) !== null).toBe(true);
    expect(await draftBySubject(owner.api, a)).toBeNull();
    await expect
      .poll(
        async () =>
          (await owner.api.call('listOutbox')).items.filter((i) => subjects.includes(i.subject))
            .length,
      )
      .toBe(0);
    // A decision taken cannot be taken again.
    const gone = await owner.api.raw('resolveOutboxItem', {
      params: { outboxId: items[0]?.id ?? '' },
      body: { action: 'mark_sent' },
    });
    expect(gone.status()).toBe(409);
    await expect(waiting).toHaveCount(0);
    void conversationBySubject;
  });
});
