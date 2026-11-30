/**
 * Folder-by-folder sync for IMAP.
 *
 * Cursor: per folder `{ UIDVALIDITY, UIDNEXT baseline, HIGHESTMODSEQ, reported
 * UID set, initial-progress marker, flag-poll offset }`. Every batch carries a
 * cursor that describes exactly the changes emitted so far, so the engine can
 * commit both atomically and a crash resumes mid-folder.
 *
 * - Initial: the `since` window, newest first, metadata only, bounded batches.
 *   The UIDNEXT seen before the window search is the baseline: anything at or
 *   above it is picked up by the incremental pass that follows.
 * - Incremental: new UIDs (>= baseline), flag changes (CONDSTORE CHANGEDSINCE,
 *   otherwise a bounded re-poll), removals by UID set comparison.
 * - UIDVALIDITY change: `mailbox_reset`, then the folder is synced from scratch.
 * - Every fetch is BODY.PEEK / metadata on a mailbox opened with EXAMINE.
 */
import type { FetchMessageObject, ImapFlow, MailboxObject } from 'imapflow';
import {
  ProviderError,
  type AdapterLogger,
  type SyncBatch,
  type SyncChange,
  type SyncRequest,
} from '@shm/contracts';
import { throwIfAborted } from './concurrency';
import { emptyCursor, parseCursor, type FolderCursor, type SyncCursor } from './cursor';
import type { ImapConnection } from './imap-client';
import { messageKey } from './keys';
import { listFolders, signature, type MailboxInfo } from './mailboxes';
import { FLAGS_QUERY, flagsOf, METADATA_QUERY, toProviderMessage } from './message';
import { syncPriority } from './roles';
import { formatUidRanges, UidSet } from './uid-set';

export interface SyncContext {
  conn: ImapConnection;
  logger: AdapterLogger;
  flagPollLimit: number;
  /** Called with the fresh folder list (the adapter keeps roles and capabilities current). */
  onMailboxes(mailboxes: MailboxInfo[]): void;
}

class UidValidityChanged extends Error {}

const MAX_BATCH = 1_000;

/** Collects changes and cuts batches; the snapshot hook writes in-memory state into the cursor. */
class BatchBuilder {
  private changes: SyncChange[] = [];
  snapshotHook: (() => void) | null = null;

  constructor(
    private readonly size: number,
    private readonly cursor: SyncCursor,
  ) {}

  push(change: SyncChange): void {
    this.changes.push(change);
  }

  get full(): boolean {
    return this.changes.length >= this.size;
  }

  get pending(): number {
    return this.changes.length;
  }

  take(): SyncBatch {
    this.snapshotHook?.();
    const batch: SyncBatch = {
      changes: this.changes,
      cursor: JSON.stringify(this.cursor),
      progress: { done: this.cursor.done, total: null },
    };
    this.changes = [];
    return batch;
  }
}

async function examine(
  client: ImapFlow,
  path: string,
  expectedUidValidity: number | null,
): Promise<MailboxObject> {
  const mailbox = await client.mailboxOpen(path, { readOnly: true });
  if (expectedUidValidity !== null && Number(mailbox.uidValidity) !== expectedUidValidity) {
    throw new UidValidityChanged();
  }
  return mailbox;
}

function uidsOf(result: number[] | false | undefined): number[] {
  if (Array.isArray(result)) {
    return result;
  }
  return [];
}

function* chunks<T>(items: T[], size: number): Generator<T[]> {
  for (let i = 0; i < items.length; i += size) {
    yield items.slice(i, i + size);
  }
}

export async function* runSync(
  ctx: SyncContext,
  request: SyncRequest,
  signal: AbortSignal,
): AsyncGenerator<SyncBatch> {
  const cursor = request.cursor ? parseCursor(request.cursor) : emptyCursor(request.since);
  const startText = JSON.stringify(cursor);
  const batchSize = Math.max(1, Math.min(MAX_BATCH, Math.floor(request.batchSize) || 1));
  const out = new BatchBuilder(batchSize, cursor);

  throwIfAborted(signal);
  const mailboxes = await ctx.conn.read(signal, (client) => listFolders(client));
  ctx.onMailboxes(mailboxes);

  // Mailbox structure: upserts for new/changed folders, removals for vanished ones.
  const current = new Set(mailboxes.map((m) => m.key));
  for (const key of Object.keys(cursor.mailboxes)) {
    if (!current.has(key)) {
      out.push({ type: 'mailbox_remove', mailboxKey: key });
      delete cursor.mailboxes[key];
      delete cursor.folders[key];
      if (out.full) {
        yield out.take();
      }
    }
  }
  for (const mailbox of mailboxes) {
    const sig = signature(mailbox);
    if (cursor.mailboxes[mailbox.key] !== sig) {
      out.push({ type: 'mailbox_upsert', mailbox: mailbox.provider });
      cursor.mailboxes[mailbox.key] = sig;
      if (out.full) {
        yield out.take();
      }
    }
  }
  // Folders that are no longer selectable lose their message state.
  for (const mailbox of mailboxes) {
    if (!mailbox.selectable && cursor.folders[mailbox.key]) {
      out.push({ type: 'mailbox_reset', mailboxKey: mailbox.key });
      delete cursor.folders[mailbox.key];
    }
  }

  const ordered = mailboxes
    .filter((m) => m.selectable)
    .sort((a, b) => syncPriority(a.role) - syncPriority(b.role) || a.path.localeCompare(b.path));

  for (const mailbox of ordered) {
    throwIfAborted(signal);
    let attempts = 0;
    for (;;) {
      try {
        yield* syncFolder(ctx, mailbox, cursor, out, batchSize, signal);
        break;
      } catch (err) {
        if (!(err instanceof UidValidityChanged) || attempts > 0) {
          if (err instanceof UidValidityChanged) {
            throw new ProviderError('transient', 'The folder changed during sync', {
              diagnostic: 'uidvalidity:unstable',
            });
          }
          throw err;
        }
        attempts += 1;
        // Detected between steps: reset and start the folder over.
        out.snapshotHook = null;
        out.push({ type: 'mailbox_reset', mailboxKey: mailbox.key });
        delete cursor.folders[mailbox.key];
      }
    }
    out.snapshotHook = null;
  }

  const endText = JSON.stringify(cursor);
  if (out.pending > 0 || endText !== startText || request.cursor === null) {
    yield out.take();
  }
}

async function* syncFolder(
  ctx: SyncContext,
  mailbox: MailboxInfo,
  cursor: SyncCursor,
  out: BatchBuilder,
  batchSize: number,
  signal: AbortSignal,
): AsyncGenerator<SyncBatch> {
  const { path, key } = mailbox;
  const opened = await ctx.conn.read(signal, (client) => examine(client, path, null));
  const uidValidity = Number(opened.uidValidity);
  let state: FolderCursor | undefined = cursor.folders[key];
  if (state && state.v !== uidValidity) {
    out.push({ type: 'mailbox_reset', mailboxKey: key });
    delete cursor.folders[key];
    state = undefined;
    ctx.logger.info('imap.sync.uidvalidity_reset', {});
  }
  if (!state) {
    state = {
      v: uidValidity,
      n: Math.max(1, opened.uidNext),
      m: opened.highestModseq !== undefined ? opened.highestModseq.toString() : null,
      k: '',
      i: opened.exists > 0 ? Math.max(1, opened.uidNext) : null,
      p: 0,
    };
    cursor.folders[key] = state;
  }
  const folderState = state;
  const known = UidSet.parse(folderState.k);
  out.snapshotHook = () => {
    folderState.k = known.toString();
  };

  /** UIDs upserted in this pass: their flags are already current. */
  const upsertedNow = new Set<number>();
  const upsert = (msg: FetchMessageObject): void => {
    out.push({ type: 'message_upsert', message: toProviderMessage(path, key, uidValidity, msg) });
    known.add(msg.uid);
    upsertedNow.add(msg.uid);
  };

  /* ---------------------------------------------------------- initial window */
  if (folderState.i !== null) {
    const below = folderState.i;
    const since = cursor.since;
    const windowUids = await ctx.conn.read(signal, async (client) => {
      await examine(client, path, uidValidity);
      return uidsOf(
        await client.search(since !== null ? { since: new Date(since) } : { all: true }, {
          uid: true,
        }),
      );
    });
    const pending = windowUids.filter((u) => u < below && !known.has(u)).sort((a, b) => b - a);
    for (const chunk of chunks(pending, batchSize)) {
      throwIfAborted(signal);
      const fetched = await ctx.conn.read(signal, async (client) => {
        await examine(client, path, uidValidity);
        return client.fetchAll(formatUidRanges(chunk), METADATA_QUERY, { uid: true });
      });
      const byUid = new Map(fetched.map((m) => [m.uid, m]));
      for (const uid of chunk) {
        const msg = byUid.get(uid);
        if (msg && !known.has(uid)) {
          upsert(msg);
          cursor.done += 1;
        }
        folderState.i = uid;
        if (out.full) {
          yield out.take();
        }
      }
    }
    folderState.i = null;
  }

  /* -------------------------------------------------------- incremental pass */
  const status = await ctx.conn.read(signal, (client) => examine(client, path, uidValidity));
  const modseqAtStart = status.highestModseq;

  // New messages at or above the baseline. `n:*` also matches the highest UID when
  // n is above it, so results are filtered.
  if (status.uidNext > folderState.n) {
    const baseline = folderState.n;
    const fresh = await ctx.conn.read(signal, async (client) => {
      await examine(client, path, uidValidity);
      return uidsOf(await client.search({ uid: `${baseline}:*` }, { uid: true }));
    });
    const newUids = fresh.filter((u) => u >= baseline && !known.has(u)).sort((a, b) => a - b);
    for (const chunk of chunks(newUids, batchSize)) {
      throwIfAborted(signal);
      const fetched = await ctx.conn.read(signal, async (client) => {
        await examine(client, path, uidValidity);
        return client.fetchAll(formatUidRanges(chunk), METADATA_QUERY, { uid: true });
      });
      for (const msg of fetched.sort((a, b) => a.uid - b.uid)) {
        if (msg.uid >= baseline && !known.has(msg.uid)) {
          upsert(msg);
          if (out.full) {
            yield out.take();
          }
        }
      }
    }
    folderState.n = Math.max(folderState.n, status.uidNext, (newUids[newUids.length - 1] ?? 0) + 1);
  }

  // Flag changes.
  const condstore =
    ctx.conn.client?.capabilities.has('CONDSTORE') === true && modseqAtStart !== undefined;
  if (condstore && folderState.m !== null && modseqAtStart !== undefined) {
    const since = BigInt(folderState.m);
    if (modseqAtStart > since) {
      const changed = await ctx.conn.read(signal, async (client) => {
        await examine(client, path, uidValidity);
        return client.fetchAll('1:*', FLAGS_QUERY, { uid: true, changedSince: since });
      });
      const latest = new Map<number, FetchMessageObject>();
      for (const msg of changed) {
        latest.set(msg.uid, msg);
      }
      for (const msg of latest.values()) {
        if (known.has(msg.uid) && !upsertedNow.has(msg.uid)) {
          out.push({
            type: 'message_flags',
            key: messageKey(path, uidValidity, msg.uid),
            flags: flagsOf(msg.flags),
          });
          if (out.full) {
            yield out.take();
          }
        }
      }
    }
  } else if (known.size > 0) {
    const polled = pollSelection(known, folderState.p, ctx.flagPollLimit);
    const fetched = await ctx.conn.read(signal, async (client) => {
      await examine(client, path, uidValidity);
      return client.fetchAll(formatUidRanges(polled.uids), FLAGS_QUERY, { uid: true });
    });
    const latest = new Map<number, FetchMessageObject>();
    for (const msg of fetched) {
      latest.set(msg.uid, msg);
    }
    for (const msg of latest.values()) {
      if (known.has(msg.uid) && !upsertedNow.has(msg.uid)) {
        out.push({
          type: 'message_flags',
          key: messageKey(path, uidValidity, msg.uid),
          flags: flagsOf(msg.flags),
        });
        if (out.full) {
          yield out.take();
        }
      }
    }
    folderState.p = polled.nextOffset;
  }

  // Removals: reported UIDs that no longer exist.
  if (known.size > 0) {
    const all = await ctx.conn.read(signal, async (client) => {
      await examine(client, path, uidValidity);
      return uidsOf(await client.search({ all: true }, { uid: true }));
    });
    const present = new Set(all);
    const removed: number[] = [];
    for (const uid of known) {
      if (!present.has(uid)) {
        removed.push(uid);
      }
    }
    for (const uid of removed) {
      out.push({ type: 'message_remove', key: messageKey(path, uidValidity, uid) });
      known.delete(uid);
      if (out.full) {
        yield out.take();
      }
    }
  }

  if (modseqAtStart !== undefined) {
    folderState.m = modseqAtStart.toString();
  }
  folderState.k = known.toString();
}

/**
 * Bounded flag re-poll without CONDSTORE: the newest half of the budget every
 * pass, plus a rotating window over the older messages.
 */
export function pollSelection(
  known: UidSet,
  offset: number,
  limit: number,
): { uids: number[]; nextOffset: number } {
  const all = [...known.descending()];
  const newestCount = Math.min(all.length, Math.ceil(limit / 2));
  const uids = all.slice(0, newestCount);
  const older = all.slice(newestCount);
  if (older.length === 0) {
    return { uids, nextOffset: 0 };
  }
  const windowSize = Math.min(older.length, limit - newestCount);
  const start = offset % older.length;
  for (let i = 0; i < windowSize; i++) {
    const uid = older[(start + i) % older.length];
    if (uid !== undefined) {
      uids.push(uid);
    }
  }
  return { uids: uids.sort((a, b) => a - b), nextOffset: (start + windowSize) % older.length };
}
