/**
 * Sync cursor: JSON persisted by the engine atomically with each batch.
 * Validated on the way in; anything unexpected is `invalid_cursor`.
 */
import { ProviderError } from '@shm/contracts';
import { z } from 'zod';

export const FolderCursor = z.object({
  /** UIDVALIDITY the state belongs to. */
  v: z.number().int().min(1).max(0xffffffff),
  /** UIDNEXT baseline: every UID below it was considered by the initial window. */
  n: z.number().int().min(1).max(0x100000000),
  /** HIGHESTMODSEQ after the last completed pass (CONDSTORE), as a decimal string. */
  m: z
    .string()
    .regex(/^\d{1,20}$/)
    .nullable(),
  /** UIDs reported to the engine, as a sequence set. */
  k: z.string().regex(/^(\d+(:\d+)?(,\d+(:\d+)?)*)?$/),
  /** Initial sync in progress: next batch takes window UIDs below this value. Null when done. */
  i: z.number().int().min(0).max(0x100000000).nullable(),
  /** Rotating offset of the bounded flag re-poll (servers without CONDSTORE). */
  p: z.number().int().min(0),
});
export type FolderCursor = z.infer<typeof FolderCursor>;

export const SyncCursor = z.object({
  version: z.literal(1),
  /** Initial-sync window lower bound (epoch ms) chosen at the first sync. */
  since: z.number().int().nullable(),
  /** Per-folder state keyed by mailbox key. */
  folders: z.record(z.string(), FolderCursor),
  /** Mailbox signature per key, to report only changed mailboxes. */
  mailboxes: z.record(z.string(), z.string()),
  /** Messages reported by the initial sync so far. */
  done: z.number().int().min(0),
});
export type SyncCursor = z.infer<typeof SyncCursor>;

export function parseCursor(text: string): SyncCursor {
  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch {
    throw new ProviderError('invalid_cursor', 'Sync state is unreadable', {
      diagnostic: 'cursor:json',
    });
  }
  const parsed = SyncCursor.safeParse(json);
  if (!parsed.success) {
    throw new ProviderError('invalid_cursor', 'Sync state is invalid', {
      diagnostic: 'cursor:schema',
    });
  }
  return parsed.data;
}

export function emptyCursor(since: number | null): SyncCursor {
  return { version: 1, since, folders: {}, mailboxes: {}, done: 0 };
}
