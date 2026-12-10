import type {
  ActionResult,
  ActionType,
  ConversationDetail,
  ConversationId,
  ConversationSummary,
  FolderId,
  Mailbox,
  MailboxId,
  MailboxRole,
  OperationId,
  Priority,
  ViewId,
} from '@offtray/contracts';
import type { QueryClient } from '@tanstack/react-query';
import { call, errorMessage, isApiError } from '../../api/client';
import { forEachListCache, type ListData, type ListSpec, qk } from '../../api/queries';
import { newOperationId } from '../../lib/ids';
import { showToast, type ToastAction } from '../../state/toasts';

export interface TriageRequest {
  type: ActionType;
  ids: ConversationId[];
  mailboxId?: MailboxId;
  snoozeUntil?: string;
  priority?: Priority;
  /** For `set_folder`: the app-only folder, or null to take the conversations out of theirs. */
  folderId?: FolderId | null;
  /** For `set_folder`: whether the target folder hides its conversations from the Inbox. */
  skipInbox?: boolean;
  /** Overrides the default toast text, e.g. "Snoozed until Tomorrow 8:00 AM". */
  message?: string;
}

/** Where a cached list lives, for deciding whether an action removes a row from it. */
type Place =
  | { kind: 'view'; view: ViewId }
  | { kind: 'mailbox'; role: MailboxRole | null; id: MailboxId }
  | { kind: 'folder'; id: FolderId }
  | { kind: 'search' };

/** Where `set_folder` files conversations, for deciding which lists they leave. */
export interface FolderTarget {
  id: FolderId | null;
  skipInbox: boolean;
}

const INBOXISH: readonly ViewId[] = ['inbox', 'unread', 'priority'];

/** Whether an action takes a conversation out of a list (the server reconciles later). */
export function leavesList(
  type: ActionType,
  place: Place,
  target?: MailboxId,
  folder?: FolderTarget,
): boolean {
  if (place.kind === 'search') return false;
  if (place.kind === 'folder') {
    // A folder lists its conversations that are not snoozed and not only in trash or junk;
    // Done (archived) conversations stay in it (ADR 0025).
    switch (type) {
      case 'snooze':
      case 'trash':
      case 'spam':
        return true;
      case 'set_folder':
        return folder !== undefined && folder.id !== place.id;
      default:
        return false;
    }
  }
  const view = place.kind === 'view' ? place.view : null;
  const role = place.kind === 'mailbox' ? place.role : null;
  switch (type) {
    case 'done':
      return (view !== null && INBOXISH.includes(view)) || role === 'inbox';
    case 'snooze':
      return (view !== null && [...INBOXISH, 'pinned'].includes(view)) || role === 'inbox';
    case 'unsnooze':
      return view === 'snoozed';
    case 'trash':
      return view !== 'trash' && role !== 'trash';
    case 'spam':
      return view !== 'junk' && role !== 'junk';
    case 'restore':
      return (
        view === 'done' ||
        view === 'trash' ||
        view === 'junk' ||
        role === 'archive' ||
        role === 'trash' ||
        role === 'junk'
      );
    case 'not_spam':
      return view === 'junk' || role === 'junk';
    case 'move':
      return (
        (view !== null && INBOXISH.includes(view)) ||
        (place.kind === 'mailbox' && place.id !== target)
      );
    case 'set_folder':
      // Only a folder that skips the Inbox takes mail out of the Inbox-cut views.
      return view !== null && INBOXISH.includes(view) && !!folder?.id && folder.skipInbox;
    default:
      return false;
  }
}

/** The optimistic field changes of an action on one conversation. */
export function applyFields(c: ConversationSummary, r: TriageRequest): ConversationSummary {
  switch (r.type) {
    case 'mark_read':
      return { ...c, unreadCount: 0 };
    case 'mark_unread':
      return { ...c, unreadCount: Math.max(1, c.unreadCount) };
    case 'star':
      return { ...c, starred: true };
    case 'unstar':
      return { ...c, starred: false };
    case 'pin':
      return { ...c, pinned: true };
    case 'unpin':
      return { ...c, pinned: false };
    case 'snooze':
      return { ...c, snoozedUntil: r.snoozeUntil ?? c.snoozedUntil };
    case 'unsnooze':
      return { ...c, snoozedUntil: null };
    case 'set_priority':
      return { ...c, priority: r.priority ?? c.priority };
    case 'done':
      return { ...c, roles: [...c.roles.filter((x) => x !== 'inbox'), 'archive'] };
    case 'trash':
      return { ...c, roles: ['trash'] };
    case 'spam':
      return { ...c, roles: ['junk'] };
    case 'restore':
    case 'not_spam':
      return { ...c, roles: ['inbox'] };
    case 'move':
      return r.mailboxId ? { ...c, mailboxIds: [r.mailboxId] } : c;
    case 'set_folder':
      return { ...c, folderId: r.folderId ?? null };
    default:
      return c;
  }
}

function placeOf(key: readonly unknown[], mailboxes: Mailbox[] | undefined): Place {
  if (key[0] === 'search') return { kind: 'search' };
  const spec = (key[1] ?? {}) as ListSpec;
  if (spec.folderId) return { kind: 'folder', id: spec.folderId };
  if (spec.mailboxId) {
    const mb = mailboxes?.find((m) => m.id === spec.mailboxId);
    return { kind: 'mailbox', role: mb?.role ?? null, id: spec.mailboxId };
  }
  return { kind: 'view', view: spec.view ?? 'inbox' };
}

type Snapshot = [readonly unknown[], unknown][];

/** Applies the optimistic change to every cached list and detail; returns what to restore on failure. */
export function applyOptimistic(qc: QueryClient, r: TriageRequest): Snapshot {
  const ids = new Set<string>(r.ids);
  const mailboxes = qc.getQueryData<Mailbox[]>(qk.mailboxes);
  const snapshot: Snapshot = [];
  forEachListCache(qc, (key, data) => {
    if (!data.pages.some((p) => p.items.some((c) => ids.has(c.id)))) return undefined;
    snapshot.push([key, data]);
    const remove = leavesList(
      r.type,
      placeOf(key, mailboxes),
      r.mailboxId,
      r.type === 'set_folder' ? { id: r.folderId ?? null, skipInbox: !!r.skipInbox } : undefined,
    );
    const next: ListData = {
      ...data,
      pages: data.pages.map((p) => ({
        ...p,
        items: remove
          ? p.items.filter((c) => !ids.has(c.id))
          : p.items.map((c) => (ids.has(c.id) ? applyFields(c, r) : c)),
      })),
    };
    return next;
  });
  for (const id of r.ids) {
    const key = qk.conversation(id);
    const detail = qc.getQueryData<ConversationDetail>(key);
    if (!detail) continue;
    snapshot.push([key, detail]);
    qc.setQueryData<ConversationDetail>(key, {
      ...detail,
      conversation: applyFields(detail.conversation, r),
      messages:
        r.type === 'mark_read' || r.type === 'mark_unread'
          ? detail.messages.map((m, i, all) => ({
              ...m,
              unread: r.type === 'mark_read' ? false : i === all.length - 1 ? true : m.unread,
            }))
          : r.type === 'star' || r.type === 'unstar'
            ? detail.messages.map((m, i, all) =>
                i === all.length - 1 ? { ...m, starred: r.type === 'star' } : m,
              )
            : detail.messages,
    });
  }
  return snapshot;
}

export function restore(qc: QueryClient, snapshot: Snapshot): void {
  for (const [key, data] of snapshot) qc.setQueryData(key, data);
}

/** Past this many targets, every cached conversation is refreshed in one sweep instead of one by one. */
const INVALIDATE_EACH_LIMIT = 50;

function invalidateAfter(qc: QueryClient, ids: ConversationId[], type?: ActionType): void {
  // Folder totals change with membership; the sidebar's unread badges come from the counts.
  if (type === 'set_folder') void qc.invalidateQueries({ queryKey: qk.folders });
  void qc.invalidateQueries({ queryKey: qk.lists });
  void qc.invalidateQueries({ queryKey: qk.searches });
  void qc.invalidateQueries({ queryKey: qk.counts });
  void qc.invalidateQueries({ queryKey: qk.mailboxes });
  if (ids.length > INVALIDATE_EACH_LIMIT) {
    void qc.invalidateQueries({ queryKey: qk.conversations });
    return;
  }
  for (const id of ids) void qc.invalidateQueries({ queryKey: qk.conversation(id) });
}

const PAST: Partial<Record<ActionType, string>> = {
  done: 'Marked done',
  trash: 'Moved to Trash',
  spam: 'Moved to Junk',
  not_spam: 'Moved to Inbox',
  restore: 'Moved to Inbox',
  snooze: 'Snoozed',
  unsnooze: 'Unsnoozed',
  move: 'Moved',
  set_folder: 'Moved to folder',
  mark_read: 'Marked read',
  mark_unread: 'Marked unread',
};

/** Actions that announce themselves with an undo toast; quick toggles do not. */
const TOASTED = new Set<ActionType>([
  'done',
  'trash',
  'spam',
  'not_spam',
  'restore',
  'snooze',
  'unsnooze',
  'move',
  'set_folder',
]);

export function toastText(r: TriageRequest): string {
  const base = r.message ?? PAST[r.type] ?? 'Done';
  return r.ids.length > 1 ? `${base} · ${r.ids.length} conversations` : base;
}

/** `ActionRequest.conversationIds` holds at most this many: larger actions go in batches. */
export const ACTION_BATCH = 500;

/** How often one request is retried while the server asks this session to slow down. */
const RATE_LIMIT_ATTEMPTS = 8;
const MAX_RATE_LIMIT_WAIT_SECONDS = 30;

const sleep = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

/**
 * Sends one request, waiting and retrying while the server rate-limits this
 * session. Safe to repeat: the operation id makes the request idempotent.
 */
async function patiently<T>(send: () => Promise<T>): Promise<T> {
  for (let attempt = 1; ; attempt += 1) {
    try {
      return await send();
    } catch (e) {
      if (!isApiError(e, 'rate_limited') || attempt >= RATE_LIMIT_ATTEMPTS) throw e;
      const seconds = Math.min(MAX_RATE_LIMIT_WAIT_SECONDS, Math.max(1, e.retryAfterSeconds ?? 1));
      await sleep(seconds * 1000);
    }
  }
}

/** What became of a triage action across all of its batches. */
export interface TriageOutcome {
  total: number;
  /** Conversations left as they were. */
  failed: number;
  /** The operations the server accepted, in the order they were sent. */
  operations: OperationId[];
}

/**
 * Runs one triage action: optimistic update, `performAction` with a fresh
 * operationId per batch of `ACTION_BATCH`, rollback on failure, and one Undo
 * toast backed by `undoAction` for every batch that went through.
 */
export async function runTriage(qc: QueryClient, r: TriageRequest): Promise<TriageOutcome | null> {
  if (r.ids.length === 0) return null;
  await qc.cancelQueries({ queryKey: qk.lists });
  await qc.cancelQueries({ queryKey: qk.searches });
  const snapshot = applyOptimistic(qc, r);

  const operations: OperationId[] = [];
  const undoable: OperationId[] = [];
  let failed = 0;
  let thrown: unknown;
  let failureMessage: string | undefined;
  for (let at = 0; at < r.ids.length; at += ACTION_BATCH) {
    const batch = r.ids.slice(at, at + ACTION_BATCH);
    const operationId = newOperationId();
    let result: ActionResult;
    try {
      result = await patiently(() =>
        call('performAction', {
          body: {
            operationId,
            type: r.type,
            conversationIds: batch,
            mailboxId: r.mailboxId,
            snoozeUntil: r.snoozeUntil,
            priority: r.priority,
            folderId: r.type === 'set_folder' ? (r.folderId ?? null) : undefined,
          },
        }),
      );
    } catch (e) {
      // Nothing after a failed batch is sent: the rest stays as it was.
      thrown = e;
      failed += r.ids.length - at;
      break;
    }
    if (result.status === 'failed') {
      failureMessage ??= result.failures[0]?.message;
      failed += r.ids.length - at;
      break;
    }
    operations.push(operationId);
    if (result.undoable) undoable.push(operationId);
    if (result.status === 'partially_failed') {
      failureMessage ??= result.failures[0]?.message;
      failed += result.failures.length;
    }
  }
  const outcome: TriageOutcome = { total: r.ids.length, failed, operations };

  const undo: ToastAction | undefined =
    undoable.length > 0
      ? {
          label: 'Undo',
          shortcut: 'Z',
          run: async () => {
            restore(qc, snapshot);
            try {
              // Newest first, so each batch is undone against the state it left.
              for (const operationId of [...undoable].reverse())
                await patiently(() => call('undoAction', { params: { operationId } }));
            } catch (e) {
              showToast({ tone: 'danger', message: `Couldn’t undo. ${errorMessage(e)}` });
            } finally {
              invalidateAfter(qc, r.ids, r.type);
            }
          },
        }
      : undefined;

  if (operations.length === 0) {
    restore(qc, snapshot);
    invalidateAfter(qc, r.ids, r.type);
    showToast({
      tone: 'danger',
      message:
        thrown !== undefined
          ? `Couldn’t complete that. ${errorMessage(thrown)} Nothing was changed.`
          : failureMessage
            ? `Couldn’t complete that: ${failureMessage}`
            : 'Couldn’t complete that. Nothing was changed.',
    });
    return outcome;
  }

  invalidateAfter(qc, r.ids, r.type);
  if (failed > 0) {
    showToast({
      tone: 'danger',
      message: `${failed} of ${r.ids.length} couldn’t be updated; they were left as they were.`,
      // Only a batched action offers Undo here: it may have changed thousands before it stopped.
      action: operations.length > 1 || r.ids.length > ACTION_BATCH ? undo : undefined,
    });
    return outcome;
  }
  if (TOASTED.has(r.type)) showToast({ message: toastText(r), action: undo });
  return outcome;
}
