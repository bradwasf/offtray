/**
 * Test harness: fake IMAP + SMTP servers with a runtime test CA, and an
 * adapter factory wired to them through an injected resolver. Structured so
 * the conformance suite from @shm/testing can reuse `createAdapter` and the
 * server control surface.
 */
import type { AdapterLogger, ServerEndpoint, SyncChange } from '@shm/contracts';
import {
  createTestPki,
  startFakeImapServer,
  startFakeSmtpServer,
  type FakeImapServer,
  type FakeSmtpServer,
  type FakeTlsConstraints,
  type TestCertificateVariant,
  type TestPki,
} from '@shm/testing-protocols';
import { expect } from 'vitest';
import {
  createImapSmtpAdapter,
  type ImapSmtpAdapter,
  type ImapSmtpConfigInput,
  type ImapSmtpRuntimeOptions,
} from '../src';
import { ImapSmtpConfig } from '../src/config';

export const USER = 'user@example.test';
export const PASSWORD = 'app-password-1';
export const IMAP_HOST = 'imap.example.test';
export const SMTP_HOST = 'smtp.example.test';

export interface LogEntry {
  level: string;
  event: string;
  fields: Record<string, string | number | boolean | null> | undefined;
}

export function recordingLogger(entries: LogEntry[]): AdapterLogger {
  const at =
    (level: string) =>
    (event: string, fields?: Record<string, string | number | boolean | null>): void => {
      entries.push({ level, event, fields });
    };
  return { debug: at('debug'), info: at('info'), warn: at('warn'), error: at('error') };
}

export interface HarnessOptions {
  imapMode?: 'implicit' | 'starttls' | 'plaintext';
  smtpMode?: 'implicit' | 'starttls' | 'plaintext';
  capabilities?: string[];
  certificate?: TestCertificateVariant;
  /** Server-side TLS constraints applied to both fakes. */
  serverTls?: FakeTlsConstraints;
}

export interface Harness {
  pki: TestPki;
  imap: FakeImapServer;
  smtp: FakeSmtpServer;
  logs: LogEntry[];
  /** Resolver used by adapters: test names to loopback, everything else unknown. */
  resolver: (host: string) => Promise<Array<{ address: string; family: 4 | 6 }>>;
  imapEndpoint(): ServerEndpoint;
  smtpEndpoint(): ServerEndpoint;
  createAdapter(
    config?: Partial<ImapSmtpConfigInput>,
    runtime?: ImapSmtpRuntimeOptions,
    password?: string,
  ): ImapSmtpAdapter;
  close(): Promise<void>;
}

export const FAST_TIMEOUTS = {
  connectMs: 3_000,
  greetingMs: 3_000,
  socketMs: 5_000,
  operationMs: 5_000,
};

export async function createHarness(options: HarnessOptions = {}): Promise<Harness> {
  const pki = await createTestPki({
    hostnames: [IMAP_HOST, SMTP_HOST],
    variant: options.certificate ?? 'valid',
  });
  const imapMode = options.imapMode ?? 'implicit';
  const smtpMode = options.smtpMode ?? 'implicit';
  const imap = await startFakeImapServer({
    tls:
      imapMode === 'plaintext'
        ? { mode: 'plaintext' }
        : { mode: imapMode, key: pki.serverKeyPem, cert: pki.serverCertPem, ...options.serverTls },
    users: [{ username: USER, password: PASSWORD }],
    ...(options.capabilities ? { capabilities: options.capabilities } : {}),
  });
  const smtp = await startFakeSmtpServer({
    tls:
      smtpMode === 'plaintext'
        ? { mode: 'plaintext' }
        : { mode: smtpMode, key: pki.serverKeyPem, cert: pki.serverCertPem, ...options.serverTls },
    users: [{ username: USER, password: PASSWORD }],
  });
  const logs: LogEntry[] = [];
  const adapters: ImapSmtpAdapter[] = [];
  const resolver = (host: string): Promise<Array<{ address: string; family: 4 | 6 }>> => {
    if (host === IMAP_HOST || host === SMTP_HOST) {
      return Promise.resolve([{ address: '127.0.0.1', family: 4 }]);
    }
    return Promise.reject(Object.assign(new Error('not found'), { code: 'ENOTFOUND' }));
  };
  const imapEndpoint = (): ServerEndpoint => ({
    host: IMAP_HOST,
    port: imap.port,
    security: imapMode === 'starttls' ? 'starttls' : 'tls',
  });
  const smtpEndpoint = (): ServerEndpoint => ({
    host: SMTP_HOST,
    port: smtp.port,
    security: smtpMode === 'starttls' ? 'starttls' : 'tls',
  });
  return {
    pki,
    imap,
    smtp,
    logs,
    resolver,
    imapEndpoint,
    smtpEndpoint,
    createAdapter(config = {}, runtime = {}, password = PASSWORD) {
      const adapter = createImapSmtpAdapter(
        {
          accountAlias: 'acct-1',
          config: ImapSmtpConfig.parse({
            imap: imapEndpoint(),
            smtp: smtpEndpoint(),
            allowPrivateNetwork: true,
            presetId: 'custom',
            emailAddress: USER,
            displayName: 'Test User',
            extraCaPem: pki.caCertPem,
            ...config,
          }),
          credentials: { type: 'password', username: USER, password },
          saveCredentials: () => Promise.resolve(),
          logger: recordingLogger(logs),
          now: () => Date.now(),
        },
        {
          resolver,
          allowNonStandardPorts: true,
          timeouts: FAST_TIMEOUTS,
          reconnectBackoffMs: { initial: 20, max: 100 },
          ...runtime,
        },
      );
      adapters.push(adapter);
      return adapter;
    },
    async close() {
      for (const adapter of adapters.splice(0)) {
        await adapter.disconnect();
      }
      await imap.close();
      await smtp.close();
    },
  };
}

/** Typed wrapper for expect.stringMatching (which returns `any`). */
export function like(pattern: RegExp): string {
  return expect.stringMatching(pattern) as string;
}

export function signal(): AbortSignal {
  return new AbortController().signal;
}

/** Drains a sync and returns all batches. */
export async function collect(
  adapter: ImapSmtpAdapter,
  request: { cursor: string | null; since?: number | null; batchSize?: number },
): Promise<Array<{ changes: SyncChange[]; cursor: string }>> {
  const batches = [];
  for await (const batch of adapter.sync(
    { cursor: request.cursor, since: request.since ?? null, batchSize: request.batchSize ?? 50 },
    signal(),
  )) {
    batches.push(batch);
  }
  return batches;
}
