/**
 * Provider key encoding.
 *
 * Mailbox key: base64url of the UTF-8 folder path (the server path as decoded
 * from modified UTF-7, delimiter included). Folder paths may contain any
 * character; base64url makes the key opaque, compact and free of separators.
 *
 * Message key: `<mailboxKey>:<UIDVALIDITY>:<UID>`. base64url never contains
 * `:`, so the three parts split unambiguously. Message-ID is never identity.
 */
import { ProviderError } from '@shm/contracts';

const B64URL = /^[A-Za-z0-9_-]+$/;
const MAX_U32 = 0xffffffff;

export function mailboxKey(path: string): string {
  return Buffer.from(path, 'utf8').toString('base64url');
}

export function mailboxPath(key: string): string {
  if (!B64URL.test(key)) {
    throw new ProviderError('not_found', 'Unknown mailbox key', { diagnostic: 'key:mailbox' });
  }
  const path = Buffer.from(key, 'base64url').toString('utf8');
  if (!path || mailboxKey(path) !== key) {
    throw new ProviderError('not_found', 'Unknown mailbox key', { diagnostic: 'key:mailbox' });
  }
  return path;
}

export interface MessageLocation {
  mailboxKey: string;
  path: string;
  uidValidity: number;
  uid: number;
}

export function messageKey(path: string, uidValidity: number | bigint, uid: number): string {
  return `${mailboxKey(path)}:${String(uidValidity)}:${uid}`;
}

export function parseMessageKey(key: string): MessageLocation {
  const parts = key.split(':');
  const [mbox, uv, uid] = parts;
  const bad = (): never => {
    throw new ProviderError('not_found', 'Unknown message key', { diagnostic: 'key:message' });
  };
  if (
    parts.length !== 3 ||
    !mbox ||
    !uv ||
    !uid ||
    !/^\d{1,10}$/.test(uv) ||
    !/^\d{1,10}$/.test(uid)
  ) {
    return bad();
  }
  const uidValidity = Number(uv);
  const uidNumber = Number(uid);
  if (uidValidity < 1 || uidValidity > MAX_U32 || uidNumber < 1 || uidNumber > MAX_U32) {
    return bad();
  }
  return { mailboxKey: mbox, path: mailboxPath(mbox), uidValidity, uid: uidNumber };
}
