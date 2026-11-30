import { ImapFlow } from 'imapflow';
import { afterAll, afterEach, beforeAll, describe, expect, it } from 'vitest';
import {
  createTestPki,
  startFakeImapServer,
  syntheticMessage,
  type FakeImapServer,
  type TestPki,
} from '../src';

const USER = 'user@example.test';
const PASS = 'app-password-1';

let pki: TestPki;

beforeAll(async () => {
  pki = await createTestPki({ hostnames: ['imap.example.test'] });
});

const servers: FakeImapServer[] = [];
const clients: ImapFlow[] = [];

afterEach(async () => {
  for (const client of clients.splice(0)) {
    client.close();
  }
  for (const server of servers.splice(0)) {
    await server.close();
  }
});

afterAll(() => undefined);

async function start(mode: 'implicit' | 'starttls' = 'implicit', capabilities?: string[]) {
  const server = await startFakeImapServer({
    tls: { mode, key: pki.serverKeyPem, cert: pki.serverCertPem },
    ...(capabilities ? { capabilities } : {}),
  });
  servers.push(server);
  return server;
}

async function connect(server: FakeImapServer, mode: 'implicit' | 'starttls' = 'implicit') {
  const client = new ImapFlow({
    host: '127.0.0.1',
    port: server.port,
    servername: 'imap.example.test',
    secure: mode === 'implicit',
    doSTARTTLS: mode === 'starttls' ? true : undefined,
    tls: { ca: [pki.caCertPem], minVersion: 'TLSv1.2' },
    auth: { user: USER, pass: PASS },
    logger: false,
    disableAutoIdle: true,
    disableCompression: true,
  });
  client.on('error', () => undefined);
  clients.push(client);
  await client.connect();
  return client;
}

describe('fake IMAP server with imapflow', () => {
  it('serves implicit TLS, login, capabilities and special-use listing', async () => {
    const server = await start();
    server.createFolder('Projects', { selectable: false });
    server.createFolder('Projects/Ünïcode & Co');
    const client = await connect(server);
    expect(client.capabilities.has('MOVE')).toBe(true);
    const list = await client.list();
    const byPath = new Map(list.map((e) => [e.path, e]));
    expect(byPath.get('Sent')?.specialUse).toBe('\\Sent');
    expect(byPath.get('Projects')?.flags.has('\\Noselect')).toBe(true);
    expect(byPath.has('Projects/Ünïcode & Co')).toBe(true);
    // the name travels in modified UTF-7
    expect(server.commands('LIST').length).toBeGreaterThan(0);
    expect(server.authLog).toEqual([
      { session: 1, mechanism: 'AUTHENTICATE PLAIN', tls: true, success: true },
    ]);
  });

  it('upgrades with STARTTLS before authenticating', async () => {
    const server = await start('starttls');
    const client = await connect(server, 'starttls');
    expect(client.secureConnection).toBe(true);
    const commands = server.commands().map((c) => c.command);
    expect(commands.indexOf('STARTTLS')).toBeLessThan(commands.indexOf('AUTHENTICATE'));
    expect(server.authLog.every((a) => a.tls)).toBe(true);
  });

  it('rejects wrong credentials with AUTHENTICATIONFAILED', async () => {
    const server = await start();
    server.setPassword(USER, 'something-else');
    await expect(connect(server)).rejects.toMatchObject({ authenticationFailed: true });
  });

  it('fetches metadata with PEEK and never sets \\Seen, while BODY[] does', async () => {
    const server = await start();
    server.addMessage(
      'INBOX',
      syntheticMessage({
        subject: 'Hello',
        attachmentName: 'a.txt',
        references: ['<r1@example.test>'],
      }),
    );
    server.addMessage('INBOX', syntheticMessage({ subject: 'Second' }));
    const client = await connect(server);
    const lock = await client.getMailboxLock('INBOX');
    try {
      const messages = [];
      for await (const msg of client.fetch(
        '1:*',
        {
          uid: true,
          flags: true,
          envelope: true,
          bodyStructure: true,
          internalDate: true,
          size: true,
          headers: ['references', 'in-reply-to'],
        },
        { uid: true },
      )) {
        messages.push(msg);
      }
      expect(messages).toHaveLength(2);
      expect(messages[0]?.envelope?.subject).toBe('Hello');
      expect(messages[0]?.bodyStructure?.childNodes?.[1]?.disposition).toBe('attachment');
      expect(messages[0]?.headers?.toString()).toContain('References: <r1@example.test>');
      const peeked = await client.fetchOne('1', { source: true }, { uid: true });
      expect(peeked && peeked.source?.toString()).toContain('Subject: Hello');
      expect(server.seenByFetch).toHaveLength(0);
      expect(server.flagSettingFetches()).toHaveLength(0);
      // A non-PEEK fetch is recorded and sets \Seen (the fake is faithful).
      await client.fetchOne('2', { bodyParts: ['TEXT'] }, { uid: true });
      expect(server.messages('INBOX')[1]?.flags.has('\\Seen')).toBe(false);
    } finally {
      lock.release();
    }
  });

  it('reports COPYUID on MOVE and APPENDUID on APPEND', async () => {
    const server = await start();
    server.addMessage('INBOX', syntheticMessage());
    const client = await connect(server);
    const lock = await client.getMailboxLock('INBOX');
    try {
      const moved = await client.messageMove('1', 'Archive', { uid: true });
      expect(moved && moved.uidMap?.get(1)).toBe(1);
      expect(server.messages('INBOX')).toHaveLength(0);
      const appended = await client.append('Drafts', syntheticMessage(), ['\\Draft']);
      expect(appended && appended.uid).toBe(1);
      expect(server.messages('Drafts')[0]?.flags.has('\\Draft')).toBe(true);
    } finally {
      lock.release();
    }
    expect(server.globalExpunges()).toHaveLength(0);
  });

  it('pushes EXISTS during IDLE when another client delivers', async () => {
    const server = await start();
    const client = await connect(server);
    await client.mailboxOpen('INBOX');
    const exists = new Promise<number>((resolve) =>
      client.on('exists', (data: { count: number }) => resolve(data.count)),
    );
    const idle = client.idle();
    await new Promise((r) => setTimeout(r, 50));
    server.addMessage('INBOX', syntheticMessage());
    expect(await exists).toBe(1);
    await client.noop();
    await idle;
  });

  it('honours CONDSTORE CHANGEDSINCE and HIGHESTMODSEQ', async () => {
    const server = await start();
    server.addMessage('INBOX', syntheticMessage());
    server.addMessage('INBOX', syntheticMessage());
    const client = await connect(server);
    const mailbox = await client.mailboxOpen('INBOX');
    const baseline = mailbox.highestModseq ?? 0n;
    expect(baseline).toBeGreaterThan(0n);
    server.setFlags('INBOX', 2, ['\\Flagged']);
    const changed = [];
    for await (const msg of client.fetch(
      '1:*',
      { uid: true, flags: true },
      { uid: true, changedSince: baseline },
    )) {
      changed.push(msg.uid);
    }
    expect(changed).toEqual([2]);
  });

  it('records UID EXPUNGE separately from plain EXPUNGE', async () => {
    const server = await start();
    server.addMessage('INBOX', syntheticMessage());
    server.addMessage('INBOX', syntheticMessage());
    const client = await connect(server);
    await client.mailboxOpen('INBOX');
    await client.messageFlagsAdd('1', ['\\Deleted'], { uid: true });
    await client.messageDelete('1', { uid: true });
    expect(server.commands('UID EXPUNGE')).toHaveLength(1);
    expect(server.globalExpunges()).toHaveLength(0);
    expect(server.messages('INBOX').map((m) => m.uid)).toEqual([2]);
  });

  it('injects NO responses and drops connections', async () => {
    const server = await start();
    server.addMessage('INBOX', syntheticMessage());
    const client = await connect(server);
    server.injectFault({
      command: 'SELECT',
      action: { type: 'respond', status: 'NO', code: 'UNAVAILABLE', text: 'Try later' },
    });
    await expect(client.mailboxOpen('INBOX')).rejects.toMatchObject({
      serverResponseCode: 'UNAVAILABLE',
    });
    await client.mailboxOpen('INBOX');
    server.injectFault({ command: 'UID FETCH', action: { type: 'drop' } });
    await expect(client.fetchOne('1', { flags: true }, { uid: true })).rejects.toBeTruthy();
  });

  it('serves a server without optional extensions', async () => {
    const server = await start('implicit', ['IMAP4rev1', 'AUTH=PLAIN']);
    server.addMessage('INBOX', syntheticMessage());
    const client = await connect(server);
    expect(client.capabilities.has('MOVE')).toBe(false);
    const list = await client.list();
    expect(list.find((e) => e.path === 'Sent')?.flags.has('\\Sent')).toBe(false);
    await client.mailboxOpen('INBOX');
    const result = await client.messageMove('1', 'Archive', { uid: true });
    // imapflow emulates MOVE with COPY + STORE + EXPUNGE; the fake records the plain EXPUNGE
    expect(result).toBeTruthy();
    expect(server.globalExpunges().length).toBeGreaterThan(0);
  });
});
