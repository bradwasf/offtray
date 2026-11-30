import { ProviderError } from '@shm/contracts';
import { syntheticMessage, throttleBackoff, THROTTLE_LIMIT } from '@shm/testing-protocols';
import { afterEach, describe, expect, it } from 'vitest';
import { testImapSmtpConnection } from '../src';
import { createHarness, FAST_TIMEOUTS, PASSWORD, USER, signal, type Harness } from './harness';

const harnesses: Harness[] = [];
async function harness(options: Parameters<typeof createHarness>[0] = {}): Promise<Harness> {
  const h = await createHarness(options);
  harnesses.push(h);
  return h;
}

afterEach(async () => {
  for (const h of harnesses.splice(0)) {
    await h.close();
  }
});

async function failure(promise: Promise<unknown>): Promise<ProviderError> {
  try {
    await promise;
  } catch (err) {
    expect(err).toBeInstanceOf(ProviderError);
    return err as ProviderError;
  }
  throw new Error('expected a failure');
}

describe('connect and capabilities', () => {
  it('connects over implicit TLS and reports the negotiated TLS', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    expect(adapter.capabilities().move).toBe(false); // nothing promised before connect
    await adapter.connect(signal());
    const tls = adapter.tlsInfo();
    expect(tls?.protocol).toBe('TLSv1.3');
    expect(tls?.cipher).toMatch(/^TLS_/);
    // Node/OpenSSL offer the hybrid group first and the fake (Node defaults) accepts it.
    expect(tls?.keyExchangeGroup).toBe('X25519MLKEM768');
    expect(tls?.postQuantum).toBe(true);
    await adapter.connect(signal()); // idempotent
    expect(h.imap.authLog).toHaveLength(1);
  });

  it('connects with mandatory STARTTLS and authenticates only after the upgrade', async () => {
    const h = await harness({ imapMode: 'starttls', smtpMode: 'starttls' });
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    expect(adapter.tlsInfo()?.protocol).toBe('TLSv1.3');
    const commands = h.imap.commands().map((c) => c.command);
    expect(commands.indexOf('STARTTLS')).toBeGreaterThanOrEqual(0);
    expect(commands.indexOf('STARTTLS')).toBeLessThan(commands.indexOf('AUTHENTICATE'));
    expect(h.imap.authLog.every((a) => a.tls)).toBe(true);
  });

  it.each([
    [
      'full server',
      undefined,
      {
        move: true,
        archive: true,
        trash: true,
        spam: true,
        push: true,
        incrementalSync: 'condstore',
        serverDrafts: true,
      },
    ],
    [
      'no MOVE',
      [
        'IMAP4rev1',
        'AUTH=PLAIN',
        'UIDPLUS',
        'CONDSTORE',
        'IDLE',
        'SPECIAL-USE',
        'ENABLE',
        'NAMESPACE',
      ],
      { move: true, archive: true, push: true, serverDrafts: true },
    ],
    [
      'no MOVE, no UIDPLUS',
      ['IMAP4rev1', 'AUTH=PLAIN', 'CONDSTORE', 'IDLE', 'SPECIAL-USE'],
      { move: false, archive: false, trash: false, spam: false, serverDrafts: false },
    ],
    [
      'no CONDSTORE',
      ['IMAP4rev1', 'AUTH=PLAIN', 'MOVE', 'UIDPLUS', 'IDLE', 'SPECIAL-USE'],
      { incrementalSync: 'uid-poll', push: true },
    ],
    ['no IDLE', ['IMAP4rev1', 'AUTH=PLAIN', 'MOVE', 'UIDPLUS', 'SPECIAL-USE'], { push: false }],
  ] as const)('maps capabilities: %s', async (_name, capabilities, expected) => {
    const h = await harness(capabilities ? { capabilities: [...capabilities] } : {});
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    expect(adapter.capabilities()).toMatchObject({
      mailboxModel: 'folders',
      nativeThreads: false,
      ...expected,
    });
  });

  it('without SPECIAL-USE, falls back to well-known names, each role at most once', async () => {
    const h = await harness({ capabilities: ['IMAP4rev1', 'AUTH=PLAIN', 'MOVE', 'UIDPLUS'] });
    h.imap.createFolder('Spam');
    h.imap.createFolder('Projects');
    h.imap.createFolder('Projects/Sent');
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    const mailboxes = await adapter.listMailboxes(signal());
    const role = (name: string): string | null =>
      mailboxes.find((m) => m.path.join('/') === name)?.role ?? null;
    expect(role('INBOX')).toBe('inbox');
    expect(role('Sent')).toBe('sent');
    expect(role('Junk')).toBe('junk');
    expect(role('Spam')).toBeNull(); // Junk claimed the role first
    expect(role('Projects/Sent')).toBeNull(); // only top-level names
    expect(adapter.capabilities().archive).toBe(true);
  });

  it('decodes modified UTF-7 names, keeps hierarchy and non-selectable folders, with stable keys', async () => {
    const h = await harness();
    h.imap.createFolder('Équipe', { selectable: false });
    h.imap.createFolder('Équipe/Réunions & Notes');
    const adapter = h.createAdapter();
    const first = await adapter.listMailboxes(signal());
    const second = await adapter.listMailboxes(signal());
    expect(second.map((m) => m.key)).toEqual(first.map((m) => m.key));
    const parent = first.find((m) => m.name === 'Équipe');
    const child = first.find((m) => m.name === 'Réunions & Notes');
    expect(parent?.selectable).toBe(false);
    expect(child?.path).toEqual(['Équipe', 'Réunions & Notes']);
    expect(child?.parentKey).toBe(parent?.key);
    expect(child?.kind).toBe('folder');
  });

  it('maps a rejected password to auth', async () => {
    const h = await harness();
    const adapter = h.createAdapter({}, {}, 'wrong-password');
    const err = await failure(adapter.connect(signal()));
    expect(err.category).toBe('auth');
    expect(err.message).not.toContain(USER);
  });

  it('maps throttling to rate_limited', async () => {
    const h = await harness();
    h.imap.addMessage('INBOX', syntheticMessage());
    const adapter = h.createAdapter();
    const key = await firstKey(adapter);
    h.imap.injectFault({ command: 'EXAMINE', action: THROTTLE_LIMIT });
    const err = await failure(adapter.fetchRaw(key ?? '', signal()));
    expect(err.category).toBe('rate_limited');
    expect(err.diagnostic).toBe('imap:NO:LIMIT');
  });

  it('maps a server back-off response to rate_limited with retryAfter', async () => {
    const h = await harness();
    h.imap.addMessage('INBOX', syntheticMessage());
    const adapter = h.createAdapter();
    const key = await firstKey(adapter);
    h.imap.injectFault({ command: 'EXAMINE', action: throttleBackoff(20) });
    const err = await failure(adapter.fetchRaw(key ?? '', signal()));
    expect(err.category).toBe('rate_limited');
    expect(err.retryAfterMs).toBe(20);
  });

  it('maps UNAVAILABLE to transient', async () => {
    const h = await harness();
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    h.imap.injectFault({
      command: 'LIST',
      action: { type: 'respond', status: 'NO', code: 'UNAVAILABLE' },
    });
    const err = await failure(adapter.listMailboxes(signal()));
    expect(err.category).toBe('transient');
  });

  it('does not leave credentials, addresses or folder names in logs', async () => {
    const h = await harness();
    h.imap.createFolder('Private Folder Name');
    const adapter = h.createAdapter();
    await adapter.connect(signal());
    const text = JSON.stringify(h.logs);
    expect(text).not.toContain(PASSWORD);
    expect(text).not.toContain(USER);
    expect(text).not.toContain('Private Folder Name');
  });
});

async function firstKey(
  adapter: ReturnType<Harness['createAdapter']>,
): Promise<string | undefined> {
  for await (const batch of adapter.sync({ cursor: null, since: null, batchSize: 100 }, signal())) {
    for (const change of batch.changes) {
      if (change.type === 'message_upsert') {
        return change.message.key;
      }
    }
  }
  return undefined;
}

describe('TLS failures fail closed', () => {
  it.each(['expired', 'wrong-hostname', 'untrusted-ca', 'self-signed'] as const)(
    '%s certificate => tls, no credentials sent',
    async (certificate) => {
      const h = await harness({ certificate });
      const adapter = h.createAdapter();
      const err = await failure(adapter.connect(signal()));
      expect(err.category).toBe('tls');
      expect(h.imap.authLog).toHaveLength(0);
      expect(h.imap.commands('LOGIN')).toHaveLength(0);
      expect(h.imap.commands('AUTHENTICATE')).toHaveLength(0);
      const outcome = await adapter.send(
        {
          raw: new TextEncoder().encode(syntheticMessage()),
          envelope: { from: USER, to: ['to@example.test'] },
          identityKey: 'primary',
          draftKey: null,
          messageId: '<x@example.test>',
        },
        signal(),
      );
      expect(outcome).toMatchObject({ status: 'rejected', error: { category: 'tls' } });
      expect(h.smtp.authLog).toHaveLength(0);
      expect(h.smtp.messages).toHaveLength(0);
    },
  );

  it('refuses a server that does not offer STARTTLS when STARTTLS is required', async () => {
    const h = await harness({ imapMode: 'plaintext', smtpMode: 'plaintext' });
    const adapter = h.createAdapter({
      imap: { ...h.imapEndpoint(), security: 'starttls' },
      smtp: { ...h.smtpEndpoint(), security: 'starttls' },
    });
    const err = await failure(adapter.connect(signal()));
    expect(err.category).toBe('tls');
    expect(h.imap.authLog).toHaveLength(0);
    expect(h.imap.commands().map((c) => c.command)).not.toContain('LOGIN');
    const outcome = await adapter.send(
      {
        raw: new TextEncoder().encode(syntheticMessage()),
        envelope: { from: USER, to: ['to@example.test'] },
        identityKey: 'primary',
        draftKey: null,
        messageId: '<x@example.test>',
      },
      signal(),
    );
    expect(outcome).toMatchObject({ status: 'rejected', error: { category: 'tls' } });
    expect(h.smtp.authLog).toHaveLength(0);
  });

  it('refuses a plaintext-only server when implicit TLS is configured', async () => {
    const h = await harness({ imapMode: 'plaintext', smtpMode: 'plaintext' });
    const adapter = h.createAdapter();
    const err = await failure(adapter.connect(signal()));
    expect(err.category).toBe('tls');
    expect(h.imap.authLog).toHaveLength(0);
    const outcome = await adapter.send(
      {
        raw: new TextEncoder().encode(syntheticMessage()),
        envelope: { from: USER, to: ['to@example.test'] },
        identityKey: 'primary',
        draftKey: null,
        messageId: '<x@example.test>',
      },
      signal(),
    );
    expect(outcome.status).toBe('rejected');
    expect(outcome.error?.category).toBe('tls');
    expect(h.smtp.authLog).toHaveLength(0);
  });
});

describe('testImapSmtpConnection', () => {
  it('reports every step with TLS info and never sends mail', async () => {
    const h = await harness({ smtpMode: 'starttls' });
    const result = await testImapSmtpConnection(
      {
        imap: h.imapEndpoint(),
        smtp: h.smtpEndpoint(),
        auth: { type: 'password', username: USER, password: PASSWORD },
        allowPrivateNetwork: true,
      },
      {
        resolver: h.resolver,
        allowNonStandardPorts: true,
        extraCaPem: h.pki.caCertPem,
        timeouts: FAST_TIMEOUTS,
        presetId: 'custom',
      },
    );
    expect(result.ok).toBe(true);
    expect(result.steps.map((s) => s.name)).toEqual([
      'resolve',
      'imap_connect',
      'imap_auth',
      'imap_capabilities',
      'smtp_connect',
      'smtp_auth',
    ]);
    expect(result.steps.find((s) => s.name === 'smtp_connect')?.tls?.protocol).toBe('TLSv1.3');
    expect(result.capabilities?.move).toBe(true);
    expect(h.smtp.messages).toHaveLength(0);
    expect(h.smtp.authLog).toEqual([expect.objectContaining({ success: true, secure: true })]);
  });

  it('pinpoints the failing step', async () => {
    const h = await harness({ certificate: 'wrong-hostname' });
    const result = await testImapSmtpConnection(
      {
        imap: h.imapEndpoint(),
        smtp: h.smtpEndpoint(),
        auth: { type: 'password', username: USER, password: PASSWORD },
        allowPrivateNetwork: true,
      },
      {
        resolver: h.resolver,
        allowNonStandardPorts: true,
        extraCaPem: h.pki.caCertPem,
        timeouts: FAST_TIMEOUTS,
      },
    );
    expect(result.ok).toBe(false);
    expect(result.steps.find((s) => s.name === 'imap_connect')).toMatchObject({
      ok: false,
      errorCategory: 'tls',
    });
    expect(result.steps.find((s) => s.name === 'smtp_connect')).toMatchObject({
      ok: false,
      errorCategory: 'tls',
    });
  });

  it('reports an auth failure at the auth step', async () => {
    const h = await harness();
    const result = await testImapSmtpConnection(
      {
        imap: h.imapEndpoint(),
        smtp: h.smtpEndpoint(),
        auth: { type: 'password', username: USER, password: 'nope' },
        allowPrivateNetwork: true,
      },
      {
        resolver: h.resolver,
        allowNonStandardPorts: true,
        extraCaPem: h.pki.caCertPem,
        timeouts: FAST_TIMEOUTS,
      },
    );
    expect(result.steps.find((s) => s.name === 'imap_connect')?.ok).toBe(true);
    expect(result.steps.find((s) => s.name === 'imap_auth')).toMatchObject({
      ok: false,
      errorCategory: 'auth',
    });
    expect(result.steps.find((s) => s.name === 'smtp_auth')).toMatchObject({
      ok: false,
      errorCategory: 'auth',
    });
  });

  it('stops at the resolve step for a policy violation', async () => {
    const h = await harness();
    const result = await testImapSmtpConnection(
      {
        imap: h.imapEndpoint(),
        smtp: h.smtpEndpoint(),
        auth: { type: 'password', username: USER, password: PASSWORD },
        allowPrivateNetwork: false,
      },
      {
        resolver: h.resolver,
        allowNonStandardPorts: true,
        extraCaPem: h.pki.caCertPem,
        timeouts: FAST_TIMEOUTS,
      },
    );
    expect(result.steps).toEqual([
      expect.objectContaining({ name: 'resolve', ok: false, errorCategory: 'permanent' }),
    ]);
    expect(h.imap.connectionCount).toBe(0);
  });
});
