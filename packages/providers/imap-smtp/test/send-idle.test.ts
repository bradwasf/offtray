import type { SendRequest } from '@shm/contracts';
import { syntheticMessage } from '@shm/testing-protocols';
import { afterEach, describe, expect, it } from 'vitest';
import { createHarness, signal, USER, type Harness } from './harness';

const harnesses: Harness[] = [];
async function harness(options: Parameters<typeof createHarness>[0] = {}): Promise<Harness> {
  const h = await createHarness(options);
  harnesses.push(h);
  return h;
}

afterEach(async () => {
  for (const h of harnesses.splice(0)) {
    expect(h.imap.flagSettingFetches()).toEqual([]);
    expect(h.imap.globalExpunges()).toEqual([]);
    await h.close();
  }
});

function request(overrides: Partial<SendRequest> = {}): SendRequest {
  // The engine has already removed the Bcc header; Bcc recipients are only in the envelope.
  const raw = syntheticMessage({
    from: `Test User <${USER}>`,
    to: ['to@example.test'],
    messageId: '<send-1@example.test>',
  });
  return {
    raw: new TextEncoder().encode(raw),
    envelope: { from: USER, to: ['to@example.test', 'hidden@example.test'] },
    identityKey: 'primary',
    draftKey: null,
    messageId: '<send-1@example.test>',
    ...overrides,
  };
}

const appendsTo = (h: Harness, folder: string): number =>
  h.imap.commands('APPEND').filter((c) => c.args.startsWith(folder)).length;

describe('send', () => {
  it('submits over TLS with Bcc only in the envelope and appends the Sent copy once', async () => {
    const h = await harness({ smtpMode: 'starttls' });
    const adapter = h.createAdapter();
    const outcome = await adapter.send(request(), signal());
    expect(outcome).toEqual({ status: 'accepted', sentCopy: 'appended' });
    expect(h.smtp.messages).toHaveLength(1);
    const received = h.smtp.messages[0];
    expect(received?.rcptTo).toEqual(['to@example.test', 'hidden@example.test']);
    expect(received?.mailFrom).toBe(USER);
    expect(received?.raw.toString()).not.toContain('hidden@example.test');
    expect(received?.secure).toBe(true);
    expect(h.smtp.authLog).toEqual([expect.objectContaining({ success: true, secure: true })]);
    expect(appendsTo(h, 'Sent')).toBe(1);
    expect(h.imap.messages('Sent')).toHaveLength(1);
    expect(h.imap.messages('Sent')[0]?.flags.has('\\Seen')).toBe(true);
  });

  it('does not append when the provider saves the Sent copy itself', async () => {
    const h = await harness();
    const adapter = h.createAdapter({}, { automaticSentCopy: true });
    const outcome = await adapter.send(request(), signal());
    expect(outcome).toEqual({ status: 'accepted', sentCopy: 'provider' });
    expect(h.imap.commands('APPEND')).toHaveLength(0);
  });

  it('removes the provider draft after an accepted send', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    const draft = await adapter.saveDraft({ raw: request().raw, replaceKey: null }, signal());
    const outcome = await adapter.send(request({ draftKey: draft.key }), signal());
    expect(outcome.status).toBe('accepted');
    expect(h.imap.messages('Drafts')).toHaveLength(0);
  });

  it('a failed Sent append never turns an accepted send into a failure', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    h.imap.injectFault({
      command: 'APPEND',
      times: 5,
      action: { type: 'respond', status: 'NO', code: 'OVERQUOTA' },
    });
    const outcome = await adapter.send(request(), signal());
    expect(outcome).toEqual({ status: 'accepted', sentCopy: 'none' });
    expect(h.imap.commands('APPEND')).toHaveLength(1); // no retry
  });

  it.each([
    ['MAIL FROM 550', { mailFrom: { code: 550 } }, 'permanent'],
    ['RCPT TO 550 (all)', { rcptTo: { code: 550 } }, 'permanent'],
    ['RCPT TO 450', { rcptTo: { code: 450 } }, 'transient'],
    ['DATA 554', { data: { code: 554 } }, 'permanent'],
    ['DATA 451', { data: { code: 451 } }, 'transient'],
  ] as const)('classifies %s as rejected/%s', async (_name, faults, category) => {
    const h = await harness();
    h.smtp.faults = { ...faults };
    const adapter = h.createAdapter();
    const outcome = await adapter.send(request(), signal());
    expect(outcome).toMatchObject({ status: 'rejected', sentCopy: 'none', error: { category } });
    expect(h.imap.commands('APPEND')).toHaveLength(0);
    expect(h.smtp.connectionCount).toBe(1);
  });

  it('reports a partial recipient rejection as accepted (delivered to the rest)', async () => {
    const h = await harness();
    h.smtp.faults = { rcptTo: { code: 550, match: (a) => a === 'hidden@example.test' } };
    const adapter = h.createAdapter();
    const outcome = await adapter.send(request(), signal());
    expect(outcome.status).toBe('accepted');
    expect(h.smtp.messages[0]?.rcptTo).toEqual(['to@example.test']);
    expect(h.logs.some((l) => l.event === 'smtp.send.partial_rejection')).toBe(true);
  });

  it('maps SMTP auth failure to rejected/auth', async () => {
    const h = await harness();
    const adapter = h.createAdapter({}, {}, 'wrong');
    const outcome = await adapter.send(request(), signal());
    expect(outcome).toMatchObject({ status: 'rejected', error: { category: 'auth' } });
    expect(h.smtp.messages).toHaveLength(0);
  });

  it('returns unknown when the connection drops after DATA, and does not retry', async () => {
    const h = await harness();
    h.smtp.faults = { dropAfterData: true };
    const adapter = h.createAdapter();
    const outcome = await adapter.send(request(), signal());
    expect(outcome).toMatchObject({
      status: 'unknown',
      sentCopy: 'none',
      error: { category: 'ambiguous' },
    });
    expect(h.smtp.connectionCount).toBe(1);
    expect(h.smtp.messages).toHaveLength(1);
    expect(h.smtp.messages[0]?.finalReplySent).toBe(false);
    expect(h.imap.commands('APPEND')).toHaveLength(0);
  });

  it('returns unknown on a timeout waiting for the final reply', async () => {
    const h = await harness();
    h.smtp.faults = { dataReplyDelayMs: 1_500 };
    const adapter = h.createAdapter(
      {},
      { timeouts: { connectMs: 3_000, greetingMs: 3_000, socketMs: 300, operationMs: 5_000 } },
    );
    const outcome = await adapter.send(request(), signal());
    expect(outcome.status).toBe('unknown');
    expect(h.smtp.connectionCount).toBe(1);
  });

  it('a timeout before DATA is a definite, transient rejection', async () => {
    const h = await harness();
    h.smtp.faults = { delayMs: 1_500 };
    const adapter = h.createAdapter(
      {},
      { timeouts: { connectMs: 3_000, greetingMs: 3_000, socketMs: 300, operationMs: 5_000 } },
    );
    const outcome = await adapter.send(request(), signal());
    expect(outcome).toMatchObject({ status: 'rejected', error: { category: 'transient' } });
  });

  it('refuses identities and senders it cannot send as, before connecting', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    expect((await adapter.send(request({ identityKey: 'other' }), signal())).status).toBe(
      'rejected',
    );
    expect(
      (
        await adapter.send(
          request({ envelope: { from: 'someone@example.org', to: ['to@example.test'] } }),
          signal(),
        )
      ).status,
    ).toBe('rejected');
    expect(
      (await adapter.send(request({ envelope: { from: USER, to: ['bad\r\naddress'] } }), signal()))
        .status,
    ).toBe('rejected');
    expect(h.smtp.connectionCount).toBe(0);
  });
});

describe('waitForChanges (IDLE)', () => {
  it('resolves when new mail arrives in the inbox', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    const controller = new AbortController();
    let resolved = false;
    const waiting = adapter.waitForChanges(controller.signal).then(() => {
      resolved = true;
    });
    await new Promise((r) => setTimeout(r, 150));
    expect(resolved).toBe(false);
    h.imap.addMessage('INBOX', syntheticMessage());
    await waiting;
    expect(resolved).toBe(true);
    expect(h.imap.commands('IDLE').length).toBeGreaterThanOrEqual(1);
    expect(h.imap.commands('EXAMINE').length).toBeGreaterThanOrEqual(1);
  });

  it('is abortable', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    const controller = new AbortController();
    const waiting = adapter.waitForChanges(controller.signal);
    setTimeout(() => controller.abort(), 100);
    await expect(waiting).rejects.toMatchObject({ name: 'AbortError' });
  });

  it('rejects with unsupported when the server lacks IDLE, so the engine polls', async () => {
    const h = await harness({
      capabilities: ['IMAP4rev1', 'AUTH=PLAIN', 'MOVE', 'UIDPLUS', 'SPECIAL-USE'],
    });
    const adapter = h.createAdapter();
    await expect(adapter.waitForChanges(signal())).rejects.toMatchObject({
      category: 'unsupported',
    });
  });

  it('re-issues IDLE periodically and reconnects after a dropped connection', async () => {
    const h = await harness();
    const adapter = h.createAdapter({}, { idleKeepaliveMs: 100 });
    const controller = new AbortController();
    const first = adapter.waitForChanges(controller.signal);
    await new Promise((r) => setTimeout(r, 450));
    expect(h.imap.commands('IDLE').length).toBeGreaterThanOrEqual(3);
    h.imap.dropConnections();
    // After a reconnect the wait resolves: changes may have been missed meanwhile.
    await first;
    expect(h.imap.connectionCount).toBe(2);
    // And the re-established connection keeps watching.
    const second = adapter.waitForChanges(controller.signal);
    await new Promise((r) => setTimeout(r, 50));
    h.imap.addMessage('INBOX', syntheticMessage());
    await second;
  });
});
