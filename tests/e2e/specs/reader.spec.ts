import type { Page } from '@playwright/test';
import { conversationBySubject, detail, listAll } from '../support/data';
import { expect, test } from '../support/fixtures';
import { openConversation, openView } from '../support/ui';

const article = (page: Page) => page.locator('article.reader');

test.describe('reader against the real server', () => {
  test('newsletter: remote images blocked until "Load images", then only images load', async ({
    app,
    owner,
    net,
  }) => {
    const conv = await conversationBySubject(
      owner.api,
      'Winter notes: wool, lamps and long evenings',
    );
    const d = await detail(owner.api, conv.id);
    const msg = d.messages.at(-1);
    if (!msg) throw new Error('no message');
    const body = await owner.api.call('getMessageBody', { params: { messageId: msg.id } });
    expect(body.blockedRemoteImages).toBeGreaterThan(0);
    expect(body.remoteImagesLoaded).toBe(false);
    expect(body.html).not.toBeNull();
    expect(body.html ?? '').not.toMatch(/https?:\/\/(img|t)\.fernhollow\.example/);

    net.imageHosts.add('img.fernhollow.example');
    net.imageHosts.add('t.fernhollow.example');
    await openView(app, 'all');
    await openConversation(app, conv.id);
    const frame = article(app).locator('iframe');
    await expect(frame).toBeVisible();
    await expect(article(app).getByText(`${body.blockedRemoteImages} remote`)).toBeVisible();
    // The frame is sandboxed without scripts and carries its own CSP.
    await expect(frame).toHaveAttribute('sandbox', 'allow-same-origin');
    await app.waitForTimeout(500);
    expect(net.offOrigin, 'no request before Load images').toEqual([]);

    await article(app).getByRole('button', { name: 'Load images' }).click();
    await expect.poll(() => net.offOrigin.length).toBeGreaterThan(0);
    await app.waitForTimeout(500);
    for (const r of net.offOrigin) {
      expect(r.resourceType, r.url).toBe('image');
      expect(r.host).toMatch(/\.fernhollow\.example$/);
      expect(r.served).toBe(true);
    }
    const loaded = await owner.api.call('getMessageBody', {
      params: { messageId: msg.id },
      query: { remoteImages: true },
    });
    expect(loaded.remoteImagesLoaded).toBe(true);
    expect(net.dialogs).toEqual([]);
    expect(net.popups).toEqual([]);
  });

  test('plain and HTML mail, a long thread and the quoted-history toggle', async ({
    app,
    owner,
  }) => {
    // The long Harbor thread of the work account.
    const harbor = await conversationBySubject(
      owner.api,
      /^(Re: )?Harbor: cutover plan for the timetable service$/,
    );
    const d = await detail(owner.api, harbor.id);
    expect(d.messages.length).toBeGreaterThanOrEqual(10);
    await openView(app, 'all');
    await openConversation(app, harbor.id);
    await expect(article(app).getByRole('heading', { level: 2 })).toHaveText(harbor.subject);
    await expect(article(app).getByText(`${d.messages.length} messages`)).toBeVisible();
    await expect(
      article(app).getByRole('list', { name: 'Messages' }).locator(':scope > li'),
    ).toHaveCount(d.messages.length);

    // Find a plain-text and an HTML body among the demo mail.
    const all = await listAll(owner.api, { view: 'inbox' });
    let plain: { conv: string; text: string } | null = null;
    let html: { conv: string } | null = null;
    let quoted: { conv: string } | null = null;
    for (const c of all) {
      if (plain && html && quoted) break;
      const det = await detail(owner.api, c.id);
      const last = det.messages.at(-1);
      if (!last || last.bodyState !== 'ready') continue;
      const b = await owner.api.call('getMessageBody', { params: { messageId: last.id } });
      if (
        !quoted &&
        ((b.text ?? '').split('\n').some((l) => l.startsWith('>')) ||
          (b.html ?? '').includes('data-offtray-quote'))
      )
        quoted = { conv: c.id };
      if (det.messages.length !== 1) continue;
      if (!b.html && b.text && !plain && !b.text.includes('\n>')) {
        const line = b.text.split('\n').find((l) => l.trim().length > 20);
        if (line) plain = { conv: c.id, text: line.trim() };
      }
      if (b.html && b.blockedRemoteImages === 0 && !html) html = { conv: c.id };
      if (
        !quoted &&
        ((b.text ?? '').split('\n').some((l) => l.startsWith('>')) ||
          (b.html ?? '').includes('data-offtray-quote'))
      )
        quoted = { conv: c.id };
    }
    if (!plain || !html || !quoted)
      throw new Error('demo data lacks a plain, HTML or quoted message');

    await openView(app, 'inbox');
    await openConversation(app, plain.conv);
    // Plain text is text in the app document (never a frame).
    await expect(article(app).locator('iframe')).toHaveCount(0);
    await expect(article(app).getByText(plain.text, { exact: false }).first()).toBeVisible();

    await openConversation(app, html.conv);
    const frame = article(app).locator('iframe');
    await expect(frame).toHaveCount(1);
    await expect(frame).toHaveAttribute('sandbox', 'allow-same-origin');
    const csp = await frame.evaluate((f) =>
      (f as HTMLIFrameElement).contentDocument
        ?.querySelector('meta[http-equiv="Content-Security-Policy"]')
        ?.getAttribute('content'),
    );
    expect(csp).toContain("default-src 'none'");

    {
      await openConversation(app, quoted.conv);
      const toggle = article(app).getByRole('button', { name: 'Show quoted text' }).last();
      await expect(toggle).toBeVisible();
      await expect(toggle).toHaveAttribute('aria-expanded', 'false');
      await toggle.click();
      await expect(
        article(app).getByRole('button', { name: 'Hide quoted text' }).last(),
      ).toHaveAttribute('aria-expanded', 'true');
    }
  });

  test('attachments: listed, downloaded with safe headers', async ({ app, owner }) => {
    const all = await listAll(owner.api, { view: 'inbox', hasAttachment: true });
    expect(all.length).toBeGreaterThan(0);
    let target: {
      conv: string;
      message: string;
      index: number;
      att: { id: string; filename: string; sizeBytes: number };
    } | null = null;
    for (const c of all) {
      const det = await detail(owner.api, c.id);
      for (const [index, m] of det.messages.entries()) {
        const a = m.attachments.find((x) => !x.inline && x.sizeBytes < 2_000_000);
        if (a) {
          target = { conv: c.id, message: m.id, index, att: a };
          break;
        }
      }
      if (target) break;
    }
    if (!target) throw new Error('no attachment found');

    await openView(app, 'inbox');
    await openConversation(app, target.conv);
    // The attachment may belong to an older, collapsed message in a thread.
    const message = article(app)
      .getByRole('list', { name: 'Messages' })
      .locator(':scope > li')
      .nth(target.index);
    await expect(message).toBeVisible();
    const collapsed = message.locator(':scope > button[aria-expanded="false"]');
    if (await collapsed.count()) await collapsed.click();
    const [file] = await Promise.all([
      app.waitForEvent('download'),
      message.getByRole('button', { name: `Download ${target.att.filename}`, exact: true }).click(),
    ]);
    expect(file.suggestedFilename()).toBe(target.att.filename);

    const res = await owner.api.raw('getAttachment', {
      params: { messageId: target.message, attachmentId: target.att.id },
    });
    expect(res.status()).toBe(200);
    const h = res.headers();
    expect(h['content-type']).toBe('application/octet-stream');
    expect(h['content-disposition']).toMatch(/^attachment;/);
    expect(h['x-content-type-options']).toBe('nosniff');
    expect(h['content-security-policy']).toContain('sandbox');
    expect(h['cache-control']).toBe('no-store');
    expect((await res.body()).length).toBe(target.att.sizeBytes);
  });

  test('raw headers view shows the server’s header block as text', async ({ app, owner }) => {
    const conv = (await listAll(owner.api, { view: 'inbox' }))[0];
    if (!conv) throw new Error('empty inbox');
    const d = await detail(owner.api, conv.id);
    const last = d.messages.at(-1);
    if (!last) throw new Error('no message');
    const headers = await owner.api.call('getMessageHeaders', { params: { messageId: last.id } });
    expect(headers.headers).toMatch(
      /^(Message-ID|Date|From|Subject|To|Received|MIME-Version|Return-Path|Delivered-To|Content-Type)/im,
    );

    await openView(app, 'inbox');
    await openConversation(app, conv.id);
    const messages = article(app).getByRole('list', { name: 'Messages' }).locator(':scope > li');
    await messages.last().getByRole('button', { name: 'Message actions' }).click();
    await app.getByRole('menuitem', { name: 'View raw headers' }).click();
    const dialog = app.getByRole('dialog', { name: 'Raw headers' });
    await expect(dialog).toBeVisible();
    const firstLine = headers.headers.split(/\r?\n/)[0] ?? '';
    await expect(dialog.locator('pre')).toContainText(firstLine);
  });
});
