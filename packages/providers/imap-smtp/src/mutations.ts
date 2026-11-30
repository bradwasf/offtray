/**
 * Mutations. Per-item outcomes; never a destructive substitute:
 * - moves use UID MOVE, or UID COPY + \Deleted + UID EXPUNGE of exactly those
 *   UIDs (UIDPLUS). With neither, items fail as `unsupported`; a global
 *   EXPUNGE (which could remove unrelated mail) is never issued.
 * - trash is a move to the trash folder, never a permanent deletion.
 */
import type { ImapFlow } from 'imapflow';
import {
  ProviderError,
  type AdapterLogger,
  type MailboxRole,
  type MutationItemOutcome,
  type MutationOutcome,
  type ProviderMutation,
} from '@shm/contracts';
import { imapError } from './errors';
import type { ImapConnection } from './imap-client';
import { mailboxPath, messageKey, parseMessageKey } from './keys';
import type { MailboxInfo } from './mailboxes';
import { formatUidRanges } from './uid-set';

export interface MutationContext {
  conn: ImapConnection;
  logger: AdapterLogger;
  mailboxes(signal: AbortSignal): Promise<MailboxInfo[]>;
}

interface Group {
  path: string;
  uidValidity: number;
  items: Array<{ key: string; uid: number }>;
}

function failed(key: string, error: ProviderError): MutationItemOutcome {
  return { key, status: 'failed', error: { category: error.category, message: error.message } };
}

function unsupported(key: string, message: string): MutationItemOutcome {
  return { key, status: 'failed', error: { category: 'unsupported', message } };
}

/** Groups keys by folder; malformed keys become `not_found` outcomes. */
function group(keys: string[], outcomes: MutationItemOutcome[]): Group[] {
  const groups = new Map<string, Group>();
  for (const key of [...new Set(keys)]) {
    let loc;
    try {
      loc = parseMessageKey(key);
    } catch {
      outcomes.push({ key, status: 'not_found' });
      continue;
    }
    const id = `${loc.mailboxKey}:${loc.uidValidity}`;
    const g = groups.get(id) ?? { path: loc.path, uidValidity: loc.uidValidity, items: [] };
    g.items.push({ key, uid: loc.uid });
    groups.set(id, g);
  }
  return [...groups.values()];
}

/**
 * Selects the group's folder read-write and returns the flags of the UIDs that
 * still exist, or null when the folder or its UIDVALIDITY is gone.
 */
async function selectExisting(
  client: ImapFlow,
  g: Group,
): Promise<Map<number, Set<string>> | null> {
  let mailbox;
  try {
    mailbox = await client.mailboxOpen(g.path, { readOnly: false });
  } catch (err) {
    const mapped = imapError(err);
    if (mapped.category === 'not_found') {
      return null;
    }
    throw mapped;
  }
  if (Number(mailbox.uidValidity) !== g.uidValidity) {
    return null;
  }
  const wanted = new Set(g.items.map((i) => i.uid));
  const fetched = await client.fetchAll(
    formatUidRanges(g.items.map((i) => i.uid)),
    { uid: true, flags: true },
    { uid: true },
  );
  const present = new Map<number, Set<string>>();
  for (const msg of fetched) {
    // `n:*` style matches cannot occur (explicit sets), but filter anyway
    if (wanted.has(msg.uid)) {
      present.set(msg.uid, msg.flags ?? new Set());
    }
  }
  return present;
}

function hasFlag(flags: Set<string>, name: string): boolean {
  for (const f of flags) {
    if (f.toLowerCase() === name.toLowerCase()) {
      return true;
    }
  }
  return false;
}

const FLAG_NAMES = { seen: '\\Seen', flagged: '\\Flagged' } as const;

async function setFlags(
  ctx: MutationContext,
  mutation: Extract<ProviderMutation, { type: 'set_flags' }>,
  signal: AbortSignal,
): Promise<MutationOutcome> {
  const outcomes: MutationItemOutcome[] = [];
  const add = mutation.add.map((f) => FLAG_NAMES[f]);
  const remove = mutation.remove.map((f) => FLAG_NAMES[f]).filter((f) => !add.includes(f));
  for (const g of group(mutation.keys, outcomes)) {
    try {
      const result = await ctx.conn.run(signal, async (client) => {
        const present = await selectExisting(client, g);
        if (!present) {
          return g.items.map((i): MutationItemOutcome => ({ key: i.key, status: 'not_found' }));
        }
        const items: MutationItemOutcome[] = [];
        const toChange: number[] = [];
        for (const item of g.items) {
          const flags = present.get(item.uid);
          if (!flags) {
            items.push({ key: item.key, status: 'not_found' });
            continue;
          }
          const needed =
            add.some((f) => !hasFlag(flags, f)) || remove.some((f) => hasFlag(flags, f));
          if (!needed) {
            items.push({ key: item.key, status: 'noop' });
          } else {
            toChange.push(item.uid);
            items.push({ key: item.key, status: 'applied' });
          }
        }
        if (toChange.length > 0) {
          const set = formatUidRanges(toChange);
          if (
            add.length > 0 &&
            !(await client.messageFlagsAdd(set, add, { uid: true, silent: true }))
          ) {
            throw new ProviderError('transient', 'The server did not apply the flags', {
              diagnostic: 'imap:store',
            });
          }
          if (
            remove.length > 0 &&
            !(await client.messageFlagsRemove(set, remove, { uid: true, silent: true }))
          ) {
            throw new ProviderError('transient', 'The server did not apply the flags', {
              diagnostic: 'imap:store',
            });
          }
        }
        return items;
      });
      outcomes.push(...result);
    } catch (err) {
      if (signal.aborted) {
        throw err;
      }
      const error = imapError(err);
      outcomes.push(...g.items.map((i) => failed(i.key, error)));
    }
  }
  return { items: outcomes };
}

/** Moves messages to `target`. Exposed for drafts and tests. */
export async function moveMessages(
  ctx: MutationContext,
  keys: string[],
  target: MailboxInfo,
  signal: AbortSignal,
): Promise<MutationOutcome> {
  const outcomes: MutationItemOutcome[] = [];
  for (const g of group(keys, outcomes)) {
    try {
      const result = await ctx.conn.run(signal, async (client) => {
        const present = await selectExisting(client, g);
        if (!present) {
          return g.items.map((i): MutationItemOutcome => ({ key: i.key, status: 'not_found' }));
        }
        const items: MutationItemOutcome[] = [];
        const toMove: Array<{ key: string; uid: number }> = [];
        for (const item of g.items) {
          if (!present.has(item.uid)) {
            items.push({ key: item.key, status: 'not_found' });
          } else if (g.path === target.path) {
            items.push({ key: item.key, status: 'noop' });
          } else {
            toMove.push(item);
          }
        }
        if (toMove.length === 0) {
          return items;
        }
        const set = formatUidRanges(toMove.map((i) => i.uid));
        const canMove = client.capabilities.has('MOVE');
        const canUidExpunge = client.capabilities.has('UIDPLUS');
        if (!canMove && !canUidExpunge) {
          return [
            ...items,
            ...toMove.map((i) =>
              unsupported(
                i.key,
                'The server supports neither MOVE nor UIDPLUS; moving could delete unrelated mail',
              ),
            ),
          ];
        }
        let response;
        if (canMove) {
          response = await client.messageMove(set, target.path, { uid: true });
        } else {
          response = await client.messageCopy(set, target.path, { uid: true });
          if (response) {
            // UIDPLUS is confirmed above: imapflow issues UID EXPUNGE for exactly `set`.
            if (!client.capabilities.has('UIDPLUS')) {
              throw new ProviderError('unsupported', 'UIDPLUS is required', {
                diagnostic: 'imap:no-uidplus',
              });
            }
            const removed = await client.messageDelete(set, { uid: true });
            if (!removed) {
              throw new ProviderError(
                'transient',
                'The message was copied but not removed from the source folder',
                {
                  diagnostic: 'imap:expunge',
                },
              );
            }
          }
        }
        if (!response) {
          throw new ProviderError('transient', 'The server did not move the messages', {
            diagnostic: 'imap:move',
          });
        }
        const destValidity = response.uidValidity;
        for (const item of toMove) {
          const newUid = response.uidMap?.get(item.uid);
          items.push({
            key: item.key,
            status: 'applied',
            newMailboxKey: target.key,
            // Without COPYUID the new key is unknown; the engine reconciles on the next sync.
            ...(newUid !== undefined && destValidity !== undefined
              ? { newKey: messageKey(target.path, destValidity, newUid) }
              : {}),
          });
        }
        return items;
      });
      outcomes.push(...result);
    } catch (err) {
      if (signal.aborted) {
        throw err;
      }
      const error = imapError(err);
      outcomes.push(...g.items.map((i) => failed(i.key, error)));
    }
  }
  return { items: outcomes };
}

const ROLE_FOR: Partial<Record<ProviderMutation['type'], MailboxRole>> = {
  archive: 'archive',
  restore_to_inbox: 'inbox',
  trash: 'trash',
  spam: 'junk',
};

export async function applyMutation(
  ctx: MutationContext,
  mutation: ProviderMutation,
  signal: AbortSignal,
): Promise<MutationOutcome> {
  switch (mutation.type) {
    case 'set_flags':
      return setFlags(ctx, mutation, signal);
    case 'add_mailbox':
    case 'remove_mailbox':
      return {
        items: [...new Set(mutation.keys)].map((key) =>
          unsupported(key, 'Folders hold exactly one copy of a message; labels are not supported'),
        ),
      };
    case 'move': {
      let path: string;
      try {
        path = mailboxPath(mutation.toMailboxKey);
      } catch {
        return {
          items: [...new Set(mutation.keys)].map((key) =>
            failed(key, new ProviderError('not_found', 'The target folder does not exist')),
          ),
        };
      }
      const mailboxes = await ctx.mailboxes(signal);
      const target = mailboxes.find((m) => m.path === path && m.selectable);
      if (!target) {
        return {
          items: [...new Set(mutation.keys)].map((key) =>
            failed(key, new ProviderError('not_found', 'The target folder does not exist')),
          ),
        };
      }
      return moveMessages(ctx, mutation.keys, target, signal);
    }
    case 'archive':
    case 'restore_to_inbox':
    case 'trash':
    case 'spam': {
      const role = ROLE_FOR[mutation.type] ?? 'inbox';
      const mailboxes = await ctx.mailboxes(signal);
      const target =
        role === 'inbox'
          ? mailboxes.find((m) => m.role === 'inbox')
          : mailboxes.find((m) => m.role === role && m.selectable);
      if (!target) {
        return {
          items: [...new Set(mutation.keys)].map((key) =>
            unsupported(key, `This account has no ${role} folder`),
          ),
        };
      }
      return moveMessages(ctx, mutation.keys, target, signal);
    }
  }
}
