import type {
  ActionResult,
  ActionType,
  ConversationDetail,
  ConversationId,
  ConversationSummary,
  Mailbox,
  MailboxId,
  MailboxRole,
  Priority,
  ViewId,
} from '@offtray/contracts';
import type { QueryClient } from '@tanstack/react-query';
import { call, errorMessage } from '../../api/client';
import { forEachListCache, type ListData, type ListSpec, qk } from '../../api/queries';
import { newOperationId } from '../../lib/ids';
import { showToast } from '../../state/toasts';

export interface TriageRequest {
  type: ActionType;
  ids: ConversationId[];
  mailboxId?: MailboxId;
  snoozeUntil?: string;
  priority?: Priority;
  /** Overrides the default toast text, e.g. "Snoozed until Tomorrow 8:00 AM". */
  message?: string;
}

/** Where a cached list lives, for deciding whether an action removes a row from it. */
type Place =
  | { kind: 'view'; view: ViewId }
  | { kind: 'mailbox'; role: MailboxRole | null; id: MailboxId }
  | { kind: 'search' };

const INBOXISH: readonly ViewId[] = ['inbox', 'unread', 'priority'];

/** Whether an action takes a conversation out of a list (the server reconciles later). */
export function leavesList(type: ActionType, place: Place, target?: MailboxId): boolean {
  if (place.kind === 'search') return false;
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
    default:
      return c;
  }
}

function placeOf(key: readonly unknown[], mailboxes: Mailbox[] | undefined): Place {
  if (key[0] === 'search') return { kind: 'search' };
  const spec = (key[1] ?? {}) as ListSpec;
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
    const remove = leavesList(r.type, placeOf(key, mailboxes), r.mailboxId);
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

function invalidateAfter(qc: QueryClient, ids: ConversationId[]): void {
  void qc.invalidateQueries({ queryKey: qk.lists });
  void qc.invalidateQueries({ queryKey: qk.searches });
  void qc.invalidateQueries({ queryKey: qk.counts });
  void qc.invalidateQueries({ queryKey: qk.mailboxes });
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
]);

export function toastText(r: TriageRequest): string {
  const base = r.message ?? PAST[r.type] ?? 'Done';
  return r.ids.length > 1 ? `${base} · ${r.ids.length} conversations` : base;
}

/**
 * Runs one triage action: optimistic update, `performAction` with a fresh
 * operationId, rollback on failure, and an Undo toast backed by `undoAction`.
 */
export async function runTriage(qc: QueryClient, r: TriageRequest): Promise<ActionResult | null> {
  if (r.ids.length === 0) return null;
  await qc.cancelQueries({ queryKey: qk.lists });
  await qc.cancelQueries({ queryKey: qk.searches });
  const snapshot = applyOptimistic(qc, r);
  const operationId = newOperationId();
  let result: ActionResult;
  try {
    result = await call('performAction', {
      body: {
        operationId,
        type: r.type,
        conversationIds: r.ids,
        mailboxId: r.mailboxId,
        snoozeUntil: r.snoozeUntil,
        priority: r.priority,
      },
    });
  } catch (e) {
    restore(qc, snapshot);
    invalidateAfter(qc, r.ids);
    showToast({
      tone: 'danger',
      message: `Couldn’t complete that. ${errorMessage(e)} Nothing was changed.`,
    });
    return null;
  }

  if (result.status === 'failed') {
    restore(qc, snapshot);
    invalidateAfter(qc, r.ids);
    showToast({
      tone: 'danger',
      message: result.failures[0]?.message
        ? `Couldn’t complete that: ${result.failures[0].message}`
        : 'Couldn’t complete that. Nothing was changed.',
    });
    return result;
  }

  if (result.status === 'partially_failed') {
    invalidateAfter(qc, r.ids);
    showToast({
      tone: 'danger',
      message: `${result.failures.length} of ${r.ids.length} couldn’t be updated; they were left as they were.`,
    });
    return result;
  }

  invalidateAfter(qc, r.ids);
  if (TOASTED.has(r.type)) {
    showToast({
      message: toastText(r),
      action: result.undoable
        ? {
            label: 'Undo',
            shortcut: 'Z',
            run: async () => {
              restore(qc, snapshot);
              try {
                await call('undoAction', { params: { operationId } });
              } catch (e) {
                showToast({ tone: 'danger', message: `Couldn’t undo. ${errorMessage(e)}` });
              } finally {
                invalidateAfter(qc, r.ids);
              }
            },
          }
        : undefined,
    });
  }
  return result;
}
