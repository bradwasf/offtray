import tls from 'node:tls';
import nodemailer from 'nodemailer';
import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import {
  createTestPki,
  startFakeSmtpServer,
  syntheticMessage,
  type FakeSmtpServer,
  type TestCertificateVariant,
  type TestPki,
} from '../src';

let pki: TestPki;
const servers: FakeSmtpServer[] = [];

beforeAll(async () => {
  pki = await createTestPki({ hostnames: ['smtp.example.test'] });
});

afterEach(async () => {
  for (const server of servers.splice(0)) {
    await server.close();
  }
});

async function start(mode: 'implicit' | 'starttls') {
  const server = await startFakeSmtpServer({
    tls: { mode, key: pki.serverKeyPem, cert: pki.serverCertPem },
  });
  servers.push(server);
  return server;
}

function transport(server: FakeSmtpServer, secure: boolean) {
  return nodemailer.createTransport({
    host: '127.0.0.1',
    port: server.port,
    secure,
    requireTLS: !secure,
    tls: { ca: [pki.caCertPem], servername: 'smtp.example.test' },
    auth: { user: 'user@example.test', pass: 'app-password-1' },
    logger: false,
  });
}

describe('fake SMTP sink', () => {
  it('records the envelope and raw data over implicit TLS', async () => {
    const server = await start('implicit');
    const raw = syntheticMessage({ to: ['to@example.test'] });
    await transport(server, true).sendMail({
      envelope: { from: 'user@example.test', to: ['to@example.test', 'hidden@example.test'] },
      raw,
    });
    expect(server.messages).toHaveLength(1);
    expect(server.messages[0]?.rcptTo).toEqual(['to@example.test', 'hidden@example.test']);
    expect(server.messages[0]?.raw.toString()).not.toContain('hidden@example.test');
    expect(server.messages[0]?.secure).toBe(true);
    expect(server.authLog).toEqual([
      { method: 'PLAIN', username: 'user@example.test', success: true, secure: true },
    ]);
  });

  it('requires STARTTLS before AUTH', async () => {
    const server = await start('starttls');
    await transport(server, false).sendMail({
      envelope: { from: 'user@example.test', to: ['to@example.test'] },
      raw: syntheticMessage(),
    });
    expect(server.authLog.every((a) => a.secure)).toBe(true);
  });

  it('rejects at RCPT with the configured reply', async () => {
    const server = await start('implicit');
    server.faults.rcptTo = { code: 550, message: 'No such user' };
    await expect(
      transport(server, true).sendMail({
        envelope: { from: 'user@example.test', to: ['x@example.test'] },
        raw: syntheticMessage(),
      }),
    ).rejects.toMatchObject({ responseCode: 550, command: 'RCPT TO' });
    expect(server.messages).toHaveLength(0);
  });

  it('drops the connection after receiving DATA (ambiguous outcome)', async () => {
    const server = await start('implicit');
    server.faults.dropAfterData = true;
    await expect(
      transport(server, true).sendMail({
        envelope: { from: 'user@example.test', to: ['x@example.test'] },
        raw: syntheticMessage(),
      }),
    ).rejects.toBeTruthy();
    expect(server.messages).toHaveLength(1);
    expect(server.messages[0]?.finalReplySent).toBe(false);
  });
});

describe('test PKI', () => {
  async function handshake(variant: TestCertificateVariant): Promise<string> {
    const p = await createTestPki({ hostnames: ['imap.example.test'], variant });
    const server = tls.createServer({ key: p.serverKeyPem, cert: p.serverCertPem }, (s) => s.end());
    server.on('tlsClientError', () => undefined);
    await new Promise<void>((r) => server.listen(0, '127.0.0.1', r));
    const address = server.address();
    const port = typeof address === 'object' && address ? address.port : 0;
    try {
      return await new Promise<string>((resolve) => {
        const socket = tls.connect(
          { host: '127.0.0.1', port, servername: 'imap.example.test', ca: [p.caCertPem] },
          () => {
            socket.destroy();
            resolve('ok');
          },
        );
        socket.on('error', (err: NodeJS.ErrnoException) => resolve(err.code ?? 'error'));
      });
    } finally {
      server.close();
    }
  }

  it.each([
    ['valid', 'ok'],
    ['expired', 'CERT_HAS_EXPIRED'],
    ['wrong-hostname', 'ERR_TLS_CERT_ALTNAME_INVALID'],
    ['untrusted-ca', 'UNABLE_TO_VERIFY_LEAF_SIGNATURE'],
    ['self-signed', 'DEPTH_ZERO_SELF_SIGNED_CERT'],
  ] as const)('%s certificate -> %s', async (variant, expected) => {
    expect(await handshake(variant)).toBe(expected);
  });
});
