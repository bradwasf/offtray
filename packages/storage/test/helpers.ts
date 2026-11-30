import { randomBytes } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import type {
  AccountId,
  EmailAddress,
  MailboxRole,
  ProviderCapabilities,
  ProviderMailbox,
} from '@shm/contracts';
import { afterEach } from 'vitest';
import { type MessageInput, openDatabase, type OpenStoreOptions, type Sqlite, Store } from '../src';

const cleanups: Array<() => void> = [];

afterEach(() => {
  while (cleanups.length > 0) {
    try {
      cleanups.pop()?.();
    } catch {
      // best effort cleanup
    }
  }
});

export function tempDir(prefix = 'shm-store-'): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
  return dir;
}

export const newKey = (): Buffer => randomBytes(32);

export interface TestClock {
  now: () => number;
  set: (ms: number) => void;
  advance: (ms: number) => void;
}

export function testClock(start = Date.UTC(2026, 0, 15, 12, 0, 0)): TestClock {
  let t = start;
  return {
    now: () => t,
    set: (ms) => {
      t = ms;
    },
    advance: (ms) => {
      t += ms;
    },
  };
}

export function openTestStore(
  options: Partial<OpenStoreOptions> & { dataDir?: string; key?: Buffer } = {},
): { store: Store; dataDir: string; key: Buffer; clock: TestClock } {
  const dataDir = options.dataDir ?? join(tempDir(), 'data');
  const key = options.key ?? newKey();
  const clock = testClock();
  const store = Store.open({ dataDir, key, clock: options.clock ?? clock.now, ...options });
  cleanups.push(() => store.close());
  return { store, dataDir, key, clock };
}

export const CAPS: ProviderCapabilities = {
  mailboxModel: 'labels',
  nativeThreads: true,
  archive: true,
  trash: true,
  spam: true,
  move: true,
  copy: false,
  star: true,
  serverDrafts: true,
  serverSearch: false,
  push: false,
  automaticSentCopy: true,
  createMailbox: true,
  sendAs: true,
  incrementalSync: 'history',
};

export const FOLDER_CAPS: ProviderCapabilities = {
  ...CAPS,
  mailboxModel: 'folders',
  nativeThreads: false,
  incrementalSync: 'condstore',
};

export const ROLES: MailboxRole[] = ['inbox', 'archive', 'sent', 'drafts', 'trash', 'junk'];

/** A labels account (Gmail-like) with system labels whose keys equal their role names upper-cased. */
export function labelsAccount(store: Store, name = 'acct-a'): AccountId {
  const acct = store.accounts.create({
    provider: 'mock',
    presetId: null,
    displayName: name,
    emailAddress: `${name}@example.com`,
    capabilities: CAPS,
  });
  for (const role of ['inbox', 'sent', 'drafts', 'trash', 'junk', 'starred'] as const) {
    store.mailboxes.upsert(acct.id, mailbox(role.toUpperCase(), 'label', role));
  }
  store.mailboxes.upsert(acct.id, mailbox('Label_work', 'label', null));
  return acct.id;
}

/** A folders account (IMAP-like). */
export function foldersAccount(store: Store, name = 'acct-f'): AccountId {
  const acct = store.accounts.create({
    provider: 'imap-smtp',
    presetId: null,
    displayName: name,
    emailAddress: `${name}@example.org`,
    capabilities: FOLDER_CAPS,
    config: { imap: { host: 'imap.example.org', port: 993 } },
  });
  for (const [key, role] of [
    ['INBOX', 'inbox'],
    ['Archive', 'archive'],
    ['Sent', 'sent'],
    ['Drafts', 'drafts'],
    ['Trash', 'trash'],
    ['Junk', 'junk'],
    ['Projects', null],
  ] as const) {
    store.mailboxes.upsert(acct.id, mailbox(key, 'folder', role));
  }
  return acct.id;
}

export function mailbox(
  key: string,
  kind: 'folder' | 'label',
  role: MailboxRole | null,
): ProviderMailbox {
  return { key, kind, role, name: key, path: [key], parentKey: null, selectable: true };
}

let seq = 0;

export function addr(local: string, name: string | null = null): EmailAddress {
  return { name, address: `${local}@example.com` };
}

export function msg(
  overrides: Partial<MessageInput> & { h?: Partial<MessageInput['headers']> } = {},
): MessageInput {
  seq++;
  const key = overrides.key ?? `k${seq}`;
  const { h, ...rest } = overrides;
  const base: MessageInput = {
    key,
    threadKey: null,
    mailboxKeys: ['INBOX'],
    flags: { seen: false, flagged: false, answered: false, draft: false },
    receivedAt: Date.UTC(2026, 0, 1) + seq * 60_000,
    sizeBytes: 1234,
    headers: {
      messageId: `<${key}.${seq}@example.com>`,
      inReplyTo: null,
      references: [],
      subject: `Subject ${key}`,
      date: Date.UTC(2026, 0, 1) + seq * 60_000,
      from: [addr(`sender${seq % 7}`, `Sender ${seq % 7}`)],
      to: [addr('owner', 'Owner')],
      cc: [],
      bcc: [],
      replyTo: [],
    },
    snippet: `Snippet ${key}`,
    hasAttachments: false,
  };
  return { ...base, ...rest, headers: { ...base.headers, ...h } };
}

/** A second, independent keyed connection for assertions on raw tables (WAL: sees committed data). */
export function openRaw(dataDir: string, key: Buffer): Sqlite {
  return openDatabase({ path: join(dataDir, 'mail.db'), blobPath: join(dataDir, 'blobs.db'), key })
    .db;
}
