/** LIST handling: roles, hierarchy, stable keys. */
import type { ImapFlow } from 'imapflow';
import type { MailboxRole, ProviderMailbox } from '@shm/contracts';
import { mailboxKey } from './keys';
import { assignRoles } from './roles';

export interface MailboxInfo {
  key: string;
  /** Full server path (decoded), used for commands. */
  path: string;
  delimiter: string;
  role: MailboxRole | null;
  selectable: boolean;
  provider: ProviderMailbox;
}

export function hasCap(client: ImapFlow, name: string): boolean {
  return client.capabilities.has(name);
}

/** Lists folders with LIST (SPECIAL-USE attributes when advertised). */
export async function listFolders(client: ImapFlow): Promise<MailboxInfo[]> {
  const entries = await client.list({ listOnly: true });
  const specialUse = hasCap(client, 'SPECIAL-USE') || hasCap(client, 'XLIST');
  const roles = assignRoles(
    entries.map((e) => ({ path: e.path, delimiter: e.delimiter ?? '', flags: e.flags })),
    specialUse,
  );
  const paths = new Set(entries.map((e) => e.path));
  const out: MailboxInfo[] = [];
  for (const entry of entries) {
    const delimiter = typeof entry.delimiter === 'string' ? entry.delimiter : '';
    const segments = delimiter ? entry.path.split(delimiter) : [entry.path];
    const parentPath = segments.length > 1 ? segments.slice(0, -1).join(delimiter) : null;
    const selectable =
      !hasFlag(entry.flags, '\\noselect') && !hasFlag(entry.flags, '\\nonexistent');
    const key = mailboxKey(entry.path);
    const role = roles.get(entry.path) ?? null;
    out.push({
      key,
      path: entry.path,
      delimiter,
      role,
      selectable,
      provider: {
        key,
        kind: 'folder',
        role,
        name: segments[segments.length - 1] ?? entry.path,
        path: segments,
        parentKey: parentPath !== null && paths.has(parentPath) ? mailboxKey(parentPath) : null,
        selectable,
      },
    });
  }
  return out;
}

function hasFlag(flags: Set<string>, lower: string): boolean {
  for (const f of flags) {
    if (f.toLowerCase() === lower) {
      return true;
    }
  }
  return false;
}

export function signature(mailbox: MailboxInfo): string {
  const p = mailbox.provider;
  return [p.role ?? '', p.selectable ? '1' : '0', p.parentKey ?? ''].join('|');
}

export function findRole(mailboxes: MailboxInfo[], role: MailboxRole): MailboxInfo | null {
  return mailboxes.find((m) => m.role === role && m.selectable) ?? null;
}
