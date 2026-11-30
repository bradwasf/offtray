import type { MailboxRole } from '@shm/contracts';
import { InvalidCursorError } from './errors';

export type Placement = 'inbox' | 'archive' | 'sent' | 'drafts' | 'trash' | 'junk';
export const PLACEMENTS: readonly Placement[] = [
  'inbox',
  'archive',
  'sent',
  'drafts',
  'trash',
  'junk',
];

/**
 * Exactly one placement per message, from the roles of the mailboxes holding
 * it, with precedence trash > junk > drafts > inbox > sent > archive. A message
 * in no special mailbox (a Gmail message without INBOX, an IMAP message in a
 * user folder or in the Archive folder) is `archive`. Roles `all`, `starred`
 * and `important` do not affect placement.
 */
export function placementForRoles(roles: Iterable<MailboxRole | null>): Placement {
  const set = new Set(roles);
  if (set.has('trash')) return 'trash';
  if (set.has('junk')) return 'junk';
  if (set.has('drafts')) return 'drafts';
  if (set.has('inbox')) return 'inbox';
  if (set.has('sent')) return 'sent';
  return 'archive';
}

/** The same rule in SQL, for recomputing a message's placement in place. Bind the message id. */
export const PLACEMENT_SQL = `
UPDATE messages SET placement = coalesce((
  SELECT CASE
    WHEN sum(mb.role = 'trash') > 0 THEN 'trash'
    WHEN sum(mb.role = 'junk') > 0 THEN 'junk'
    WHEN sum(mb.role = 'drafts') > 0 THEN 'drafts'
    WHEN sum(mb.role = 'inbox') > 0 THEN 'inbox'
    WHEN sum(mb.role = 'sent') > 0 THEN 'sent'
    ELSE 'archive' END
  FROM message_mailboxes mm JOIN mailboxes mb ON mb.id = mm.mailbox_id
  WHERE mm.message_id = messages.id), 'archive')
WHERE id = ?`;

/* ------------------------------------------------------------ keyset cursor */

export interface Keyset {
  t: number;
  id: string;
}

/** Sentinel that sorts after every real row for the first page. */
export const FIRST_PAGE: Keyset = { t: Number.MAX_SAFE_INTEGER, id: '￿' };

export function encodeCursor(k: Keyset): string {
  return Buffer.from(JSON.stringify([1, k.t, k.id]), 'utf8').toString('base64url');
}

export function decodeCursor(cursor: string | undefined | null): Keyset {
  if (cursor === undefined || cursor === null) return FIRST_PAGE;
  if (cursor.length > 1024 || !/^[A-Za-z0-9_-]+$/.test(cursor)) throw new InvalidCursorError();
  let v: unknown;
  try {
    v = JSON.parse(Buffer.from(cursor, 'base64url').toString('utf8'));
  } catch {
    throw new InvalidCursorError();
  }
  if (
    !Array.isArray(v) ||
    v.length !== 3 ||
    v[0] !== 1 ||
    typeof v[1] !== 'number' ||
    !Number.isSafeInteger(v[1]) ||
    typeof v[2] !== 'string' ||
    !/^[A-Za-z0-9_-]{1,64}$/.test(v[2])
  ) {
    throw new InvalidCursorError();
  }
  return { t: v[1], id: v[2] };
}
