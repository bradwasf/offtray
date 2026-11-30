/**
 * Drives the CLI as a real child process over the stdin/stdout JSON protocol,
 * with imapflow and nodemailer as the clients.
 */
import { spawn, type ChildProcessWithoutNullStreams } from 'node:child_process';
import net from 'node:net';
import { createInterface } from 'node:readline';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { ImapFlow } from 'imapflow';
import nodemailer from 'nodemailer';
import { afterEach, describe, expect, it } from 'vitest';
import { syntheticMessage } from '../src';

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const cliPath = join(repoRoot, 'packages/testing-protocols/src/cli.ts');
const USER = 'user@example.test';
const PASS = 'app-password-1';
const b64 = (s: string): string => Buffer.from(s, 'utf8').toString('base64');

interface Reply {
  id: number | string | null;
  ok: boolean;
  result?: Res;
  error?: { code: string; message: string };
}

/** Union of the result fields the tests read; every method returns a subset. */
interface Res {
  pong: boolean;
  name: string;
  protocolVersion: number;
  methods: string[];
  pki: string;
  variant: string;
  caCertPem: string;
  server: string;
  host: string;
  port: number;
  capabilities: string[];
  uid: number;
  uidValidity: number;
  changed: boolean;
  removed: boolean;
  faultId: string;
  stopped: { imap: number; smtp: number };
  connectionCount: number;
  entries: Array<{ command: string; tls: boolean; success: boolean }>;
  folders: Array<{ path: string }>;
  messages: Array<{
    flags: string[];
    rawBase64: string;
    mailFrom: string;
    rcptTo: string[];
    user: string;
    secure: boolean;
    finalReplySent: boolean;
  }>;
}

class Cli {
  readonly child: ChildProcessWithoutNullStreams;
  readonly stderr: string[] = [];
  readonly exited: Promise<number | null>;
  private readonly waiting: Array<(reply: Reply) => void> = [];
  private readonly received: Reply[] = [];
  private nextId = 1;

  constructor() {
    this.child = spawn(process.execPath, ['--import', 'tsx', cliPath], {
      cwd: repoRoot,
      stdio: ['pipe', 'pipe', 'pipe'],
    });
    this.child.stderr.on('data', (chunk: Buffer) => this.stderr.push(chunk.toString()));
    createInterface({ input: this.child.stdout }).on('line', (line) => {
      const reply = JSON.parse(line) as Reply; // a non-JSON stdout line fails the test
      const waiter = this.waiting.shift();
      if (waiter) waiter(reply);
      else this.received.push(reply);
    });
    this.exited = new Promise((resolveExit) => this.child.on('exit', (code) => resolveExit(code)));
  }

  /** Writes one raw line and resolves with the next reply. */
  sendRaw(line: string): Promise<Reply> {
    return new Promise((resolveReply) => {
      const early = this.received.shift();
      if (early) resolveReply(early);
      else this.waiting.push(resolveReply);
      this.child.stdin.write(`${line}\n`);
    });
  }

  async request(method: string, params: Record<string, unknown> = {}): Promise<Reply> {
    const id = this.nextId++;
    const reply = await this.sendRaw(JSON.stringify({ id, method, params }));
    expect(reply.id).toBe(id);
    return reply;
  }

  async call(method: string, params: Record<string, unknown> = {}): Promise<Res> {
    const reply = await this.request(method, params);
    if (!reply.ok) throw new Error(`${method}: ${reply.error?.code}: ${reply.error?.message}`);
    if (!reply.result) throw new Error(`${method}: reply without result`);
    return reply.result;
  }

  async close(): Promise<number | null> {
    this.child.stdin.end();
    return this.exited;
  }
}

const clients: Cli[] = [];
const imapClients: ImapFlow[] = [];

function startCli(): Cli {
  const cli = new Cli();
  clients.push(cli);
  return cli;
}

afterEach(async () => {
  for (const c of imapClients.splice(0)) c.close();
  for (const cli of clients.splice(0)) {
    if (cli.child.exitCode === null) {
      cli.child.stdin.end();
      await cli.exited;
    }
  }
});

function imapClient(host: string, port: number, ca: string, user = USER, pass = PASS): ImapFlow {
  const client = new ImapFlow({
    host,
    port,
    servername: 'imap.example.test',
    secure: true,
    tls: { ca: [ca], minVersion: 'TLSv1.2' },
    auth: { user, pass },
    logger: false,
    disableAutoIdle: true,
    disableCompression: true,
  });
  client.on('error', () => undefined);
  imapClients.push(client);
  return client;
}

function connectsTo(port: number): Promise<boolean> {
  return new Promise((resolveConnect) => {
    const socket = net.connect({ host: '127.0.0.1', port });
    socket.once('connect', () => {
      socket.destroy();
      resolveConnect(true);
    });
    socket.once('error', () => resolveConnect(false));
  });
}

describe('fakes CLI over stdin/stdout JSON', () => {
  it('ping, version, methods', async () => {
    const cli = startCli();
    expect(await cli.call('ping')).toEqual({ pong: true });
    const version = await cli.call('version');
    expect(version.protocolVersion).toBe(1);
    expect(version.name).toBe('@offtray/testing-protocols');
    const methods = (await cli.call('methods')).methods;
    for (const m of ['imap.start', 'imap.injectFault', 'smtp.start', 'smtp.messages', 'reset']) {
      expect(methods).toContain(m);
    }
  }, 30_000);

  it('runs a full IMAP and SMTP scenario against real clients', async () => {
    const cli = startCli();
    const pki = await cli.call('pki.create', {
      hostnames: ['imap.example.test', 'smtp.example.test'],
    });
    expect(pki.caCertPem).toContain('BEGIN CERTIFICATE');
    expect(JSON.stringify(pki)).not.toContain('PRIVATE KEY');

    const imap = await cli.call('imap.start', {
      tls: { mode: 'implicit', pki: pki.pki },
      users: [{ username: USER, password: PASS }],
      folders: [{ path: 'Projects', specialUse: null }, { path: 'Receipts' }],
    });
    expect(imap.host).toBe('127.0.0.1');
    expect(imap.capabilities).toContain('MOVE');
    const smtp = await cli.call('smtp.start', { tls: { mode: 'implicit', pki: pki.pki } });
    expect(smtp.port).not.toBe(imap.port);

    // --- IMAP: another client delivers mail, the real client sees it.
    const raw = syntheticMessage({ subject: 'Pipe scenario', messageId: '<pipe-1@example.test>' });
    const added = await cli.call('imap.addMessage', {
      server: imap.server,
      folder: 'INBOX',
      rawBase64: b64(raw),
      flags: ['\\Seen'],
      internalDate: '2026-11-30T10:00:00Z',
    });
    expect(added.uid).toBe(1);

    const client = imapClient(imap.host, imap.port, pki.caCertPem);
    await client.connect();
    const lock = await client.getMailboxLock('INBOX');
    try {
      const fetched = await client.fetchOne('1', { source: true, flags: true, uid: true });
      expect(fetched && fetched.source?.toString()).toContain('Pipe scenario');
      expect([...(fetched ? (fetched.flags ?? []) : [])]).toContain('\\Seen');
    } finally {
      lock.release();
    }
    const folders = await client.list();
    expect(folders.map((f) => f.path)).toEqual(
      expect.arrayContaining(['INBOX', 'Sent', 'Projects']),
    );

    // Queries: command log, flag-setting fetches, mailbox contents.
    const select = await cli.call('imap.commandLog', { server: imap.server, command: 'SELECT' });
    expect(select.entries.length).toBeGreaterThan(0);
    expect(select.entries[0]).toMatchObject({ command: 'SELECT', tls: true });
    const fetches = await cli.call('imap.flagSettingFetches', { server: imap.server });
    // imapflow fetches with BODY.PEEK, so nothing may have set \\Seen as a side effect.
    expect(fetches.entries).toEqual([]);
    const uidFetches = await cli.call('imap.commandLog', {
      server: imap.server,
      command: 'UID FETCH',
    });
    expect(
      uidFetches.entries.length +
        (await cli.call('imap.commandLog', { server: imap.server, command: 'FETCH' })).entries
          .length,
    ).toBeGreaterThan(0);
    expect((await cli.call('imap.globalExpunges', { server: imap.server })).entries).toEqual([]);
    const contents = await cli.call('imap.messages', {
      server: imap.server,
      folder: 'INBOX',
      includeRaw: true,
    });
    expect(contents.messages).toHaveLength(1);
    expect(contents.messages[0]?.flags).toContain('\\Seen');
    expect(Buffer.from(contents.messages[0]?.rawBase64 ?? '', 'base64').toString()).toContain(
      'Pipe scenario',
    );

    // Control: flags, folder rename, UIDVALIDITY bump, remove.
    const flagged = await cli.call('imap.setFlags', {
      server: imap.server,
      folder: 'INBOX',
      uid: 1,
      flags: ['\\Flagged'],
      mode: 'add',
    });
    expect(flagged.changed).toBe(true);
    await cli.call('imap.renameFolder', { server: imap.server, from: 'Receipts', to: 'Bills' });
    const names = (await cli.call('imap.folders', { server: imap.server })).folders.map(
      (f) => f.path,
    );
    expect(names).toContain('Bills');
    expect(names).not.toContain('Receipts');
    const before = (await cli.call('imap.messages', { server: imap.server, folder: 'INBOX' }))
      .uidValidity;
    const bumped = await cli.call('imap.bumpUidValidity', { server: imap.server, path: 'INBOX' });
    expect(bumped.uidValidity).toBeGreaterThan(before);
    expect(
      (await cli.call('imap.removeMessage', { server: imap.server, folder: 'INBOX', uid: 1 }))
        .removed,
    ).toBe(true);

    // Capabilities: disabling MOVE is visible to the next connection.
    const caps = await cli.call('imap.disableCapability', { server: imap.server, names: ['move'] });
    expect(caps.capabilities).not.toContain('MOVE');
    const second = imapClient(imap.host, imap.port, pki.caCertPem);
    await second.connect();
    expect(second.capabilities.has('MOVE')).toBe(false);
    expect(second.capabilities.has('UIDPLUS')).toBe(true);

    // Fault injection: a command-specific NO, and an authentication failure.
    const fault = await cli.call('imap.injectFault', {
      server: imap.server,
      command: 'SELECT',
      argsContains: 'Bills',
      action: { type: 'respond', status: 'NO', code: 'LIMIT', text: 'Too many requests' },
    });
    expect(fault.faultId).toMatch(/^fault-/);
    await expect(second.mailboxOpen('Bills')).rejects.toThrow();
    await second.mailboxOpen('Projects');
    await cli.call('imap.failAuth', { server: imap.server, times: 1 });
    const refused = imapClient(imap.host, imap.port, pki.caCertPem);
    await expect(refused.connect()).rejects.toThrow();
    const allowed = imapClient(imap.host, imap.port, pki.caCertPem);
    await allowed.connect();
    // The injected failure answers before the server's own credential check, so only the
    // successful attempts reach the auth log; the command log shows every attempt.
    const auth = await cli.call('imap.authLog', { server: imap.server });
    expect(auth.entries.every((a) => a.success)).toBe(true);
    const attempts = await cli.call('imap.commandLog', {
      server: imap.server,
      command: 'AUTHENTICATE',
    });
    expect(attempts.entries.length).toBeGreaterThan(auth.entries.length);
    await cli.call('imap.clearFaults', { server: imap.server });
    const stats = await cli.call('imap.stats', { server: imap.server });
    expect(stats.connectionCount).toBeGreaterThanOrEqual(3);

    // --- SMTP: send with nodemailer, read the envelope and the data back.
    const transport = (port: number) =>
      nodemailer.createTransport({
        host: smtp.host,
        port,
        secure: true,
        tls: { ca: [pki.caCertPem], servername: 'smtp.example.test' },
        auth: { user: USER, pass: PASS },
        logger: false,
      });
    await transport(smtp.port).sendMail({
      envelope: { from: USER, to: ['to@example.test', 'hidden@example.test'] },
      raw: syntheticMessage({ subject: 'Outgoing over the pipe' }),
    });
    const sent = await cli.call('smtp.messages', { server: smtp.server });
    expect(sent.messages).toHaveLength(1);
    expect(sent.messages[0]).toMatchObject({
      mailFrom: USER,
      rcptTo: ['to@example.test', 'hidden@example.test'],
      user: USER,
      secure: true,
      finalReplySent: true,
    });
    expect(Buffer.from(sent.messages[0]?.rawBase64 ?? '', 'base64').toString()).toContain(
      'Outgoing over the pipe',
    );

    await cli.call('smtp.setFaults', {
      server: smtp.server,
      faults: { rcptTo: { code: 550, message: 'No such user', addresses: ['bad@example.test'] } },
    });
    await expect(
      transport(smtp.port).sendMail({
        envelope: { from: USER, to: ['bad@example.test'] },
        raw: syntheticMessage(),
      }),
    ).rejects.toMatchObject({ responseCode: 550 });
    await cli.call('smtp.setFaults', {
      server: smtp.server,
      faults: { dropAfterData: true },
    });
    await expect(
      transport(smtp.port).sendMail({
        envelope: { from: USER, to: ['ok@example.test'] },
        raw: syntheticMessage(),
      }),
    ).rejects.toThrow();
    const afterDrop = await cli.call('smtp.messages', { server: smtp.server, clear: true });
    expect(afterDrop.messages.at(-1)).toMatchObject({ finalReplySent: false });
    expect((await cli.call('smtp.messages', { server: smtp.server })).messages).toEqual([]);
    expect(
      (await cli.call('smtp.authLog', { server: smtp.server })).entries.length,
    ).toBeGreaterThan(0);
    await cli.call('smtp.clearFaults', { server: smtp.server });

    // Stop one server: its port is released and its handle is gone.
    await cli.call('smtp.stop', { server: smtp.server });
    expect(await connectsTo(smtp.port)).toBe(false);
    expect((await cli.request('smtp.stats', { server: smtp.server })).error?.code).toBe(
      'not_found',
    );
    expect(await connectsTo(imap.port)).toBe(true);

    // reset stops everything but keeps the process.
    expect((await cli.call('reset')).stopped).toEqual({ imap: 1, smtp: 0 });
    expect(await connectsTo(imap.port)).toBe(false);
    expect(await cli.call('ping')).toEqual({ pong: true });
  }, 60_000);

  it('negative certificate variants are rejected by real clients', async () => {
    const cli = startCli();
    for (const [variant, code] of [
      ['expired', 'CERT_HAS_EXPIRED'],
      ['wrong-hostname', 'ERR_TLS_CERT_ALTNAME_INVALID'],
      ['untrusted-ca', 'UNABLE_TO_VERIFY_LEAF_SIGNATURE'],
      ['self-signed', 'DEPTH_ZERO_SELF_SIGNED_CERT'],
    ] as const) {
      const pki = await cli.call('pki.create', { hostnames: ['imap.example.test'], variant });
      expect(pki.variant).toBe(variant);
      const imap = await cli.call('imap.start', { tls: { mode: 'implicit', pki: pki.pki } });
      const client = imapClient(imap.host, imap.port, pki.caCertPem);
      await expect(client.connect()).rejects.toMatchObject({ code });
      await cli.call('imap.stop', { server: imap.server });
    }
  }, 60_000);

  it('answers malformed input with an error reply and keeps running', async () => {
    const cli = startCli();
    const bad = async (line: string) => {
      const reply = await cli.sendRaw(line);
      expect(reply.ok).toBe(false);
      return reply;
    };
    expect((await bad('this is not json')).error?.code).toBe('parse_error');
    expect((await bad('{"id": 1, "method": ')).id).toBeNull();
    expect((await bad('[1, 2]')).error?.code).toBe('invalid_request');
    expect((await bad('"text"')).error?.code).toBe('invalid_request');
    expect((await bad('{"method":"ping"}')).error?.code).toBe('invalid_request');
    const noMethod = await bad('{"id": 7}');
    expect(noMethod).toMatchObject({ id: 7, error: { code: 'invalid_request' } });
    expect(await bad('{"id": 8, "method": "nope.nothing"}')).toMatchObject({
      id: 8,
      error: { code: 'unknown_method' },
    });
    expect(await bad('{"id": 9, "method": "ping", "params": [1]}')).toMatchObject({
      id: 9,
      error: { code: 'invalid_params' },
    });
    expect(
      await bad('{"id": "s-1", "method": "imap.start", "params": {"tls": {"mode": "weird"}}}'),
    ).toMatchObject({
      id: 's-1',
      error: { code: 'invalid_params' },
    });
    expect((await cli.request('imap.stats', { server: 'imap-99' })).error?.code).toBe('not_found');
    expect((await cli.request('imap.addMessage', { server: 'x' })).error?.code).toBe('not_found');
    const pki = await cli.call('pki.create');
    const imap = await cli.call('imap.start', { tls: { mode: 'implicit', pki: pki.pki } });
    const badBase64 = await cli.request('imap.addMessage', {
      server: imap.server,
      folder: 'INBOX',
      rawBase64: 'not base64!',
    });
    expect(badBase64.error?.code).toBe('invalid_params');
    const noFolder = await cli.request('imap.addMessage', {
      server: imap.server,
      folder: 'Missing',
      rawBase64: b64('Subject: x\r\n\r\nbody\r\n'),
    });
    expect(noFolder.error?.code).toBe('failed');
    // Blank lines are ignored; the process still answers, with string ids echoed back.
    const pong = await cli.sendRaw('\n   \n{"id":"after","method":"ping"}');
    expect(pong).toEqual({ id: 'after', ok: true, result: { pong: true } });
    expect(cli.child.exitCode).toBeNull();
  }, 30_000);

  it('exits with code 0 when stdin closes and releases the ports', async () => {
    const cli = startCli();
    const pki = await cli.call('pki.create');
    const imap = await cli.call('imap.start', { tls: { mode: 'implicit', pki: pki.pki } });
    const smtp = await cli.call('smtp.start', { tls: { mode: 'starttls', pki: pki.pki } });
    expect(await connectsTo(imap.port)).toBe(true);
    expect(await connectsTo(smtp.port)).toBe(true);
    expect(await cli.close()).toBe(0);
    expect(await connectsTo(imap.port)).toBe(false);
    expect(await connectsTo(smtp.port)).toBe(false);
    // stdout carried only protocol lines; diagnostics went to stderr.
    expect(cli.stderr.join('')).toContain('stopped 1 IMAP and 1 SMTP');
  }, 30_000);
});
