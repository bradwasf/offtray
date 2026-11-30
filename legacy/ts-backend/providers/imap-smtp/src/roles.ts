/**
 * Mailbox role detection.
 *
 * 1. INBOX is always `inbox`.
 * 2. RFC 6154 SPECIAL-USE attributes (also reported via XLIST) decide roles.
 * 3. Only when the server does not advertise SPECIAL-USE (or XLIST): a
 *    conservative map of well-known English folder names, top-level only (or
 *    directly under INBOX for INBOX-namespace servers), exact case-insensitive
 *    match. Each role is assigned at most once: the first candidate in the
 *    preference order below wins and others get no role. A role that an
 *    attribute already claimed is never guessed.
 */
import type { MailboxRole } from '@shm/contracts';

const SPECIAL_USE: Record<string, MailboxRole> = {
  '\\sent': 'sent',
  '\\drafts': 'drafts',
  '\\trash': 'trash',
  '\\junk': 'junk',
  '\\archive': 'archive',
  '\\all': 'all',
  '\\flagged': 'starred',
  '\\important': 'important',
};

/** Fallback names in preference order. Deliberately short. */
export const FALLBACK_NAMES: Partial<Record<MailboxRole, string[]>> = {
  sent: ['Sent', 'Sent Items', 'Sent Messages', 'Sent Mail'],
  drafts: ['Drafts', 'Draft'],
  trash: ['Trash', 'Deleted Items', 'Deleted Messages'],
  junk: ['Junk', 'Spam', 'Junk E-mail', 'Junk Email'],
  archive: ['Archive', 'Archives'],
};

export interface RoleInput {
  path: string;
  delimiter: string;
  flags: Set<string>;
}

export function assignRoles(
  entries: RoleInput[],
  specialUseSupported: boolean,
): Map<string, MailboxRole> {
  const roles = new Map<string, MailboxRole>();
  const claimed = new Set<MailboxRole>();
  for (const entry of entries) {
    if (entry.path.toUpperCase() === 'INBOX') {
      roles.set(entry.path, 'inbox');
      claimed.add('inbox');
      continue;
    }
    for (const flag of entry.flags) {
      const role = SPECIAL_USE[flag.toLowerCase()];
      if (role && !claimed.has(role)) {
        roles.set(entry.path, role);
        claimed.add(role);
        break;
      }
    }
  }
  if (specialUseSupported) {
    return roles;
  }
  for (const [role, names] of Object.entries(FALLBACK_NAMES) as Array<[MailboxRole, string[]]>) {
    if (claimed.has(role)) {
      continue;
    }
    for (const name of names) {
      const match = entries.find((entry) => {
        if (
          roles.has(entry.path) ||
          entry.flags.has('\\Noselect') ||
          entry.flags.has('\\NonExistent')
        ) {
          return false;
        }
        const candidates = [name, `INBOX${entry.delimiter}${name}`].map((n) => n.toLowerCase());
        return candidates.includes(entry.path.toLowerCase());
      });
      if (match) {
        roles.set(match.path, role);
        claimed.add(role);
        break;
      }
    }
  }
  return roles;
}

/** Order in which folders are synced: inbox first, junk and trash last. */
export function syncPriority(role: MailboxRole | null): number {
  switch (role) {
    case 'inbox':
      return 0;
    case 'sent':
      return 1;
    case 'drafts':
      return 2;
    case 'archive':
      return 3;
    case null:
      return 4;
    case 'starred':
    case 'important':
    case 'all':
      return 5;
    case 'junk':
      return 6;
    case 'trash':
      return 7;
    default:
      return 4;
  }
}
