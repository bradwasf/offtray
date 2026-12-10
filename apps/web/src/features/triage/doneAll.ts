import type { ConversationSummary, Mailbox } from '@offtray/contracts';
import { call } from '../../api/client';
import type { ListSpec } from '../../api/queries';
import { createStore, useStore } from '../../lib/store';
import type { Filters, Location } from '../../state/app';
import { leavesList } from './triage';

/** The list request behind a location and its filters; null for search, which is not a list. */
export function listSpecFor(location: Location, filters: Filters): ListSpec | null {
  const f = {
    unread: filters.unread || undefined,
    starred: filters.starred || undefined,
    hasAttachment: filters.hasAttachment || undefined,
  };
  if (location.kind === 'mailbox') return { mailboxId: location.mailboxId, ...f };
  if (location.kind === 'folder') return { folderId: location.folderId, ...f };
  if (location.kind === 'view') return { view: location.view, accountId: location.accountId, ...f };
  return null;
}

/**
 * Whether "Mark all done" makes sense here: only where Done takes a
 * conversation out of the list (the inbox and the views cut from it).
 */
export function canDoneAll(location: Location, mailboxes: readonly Mailbox[]): boolean {
  if (location.kind === 'view') return leavesList('done', { kind: 'view', view: location.view });
  if (location.kind === 'mailbox') {
    const mailbox = mailboxes.find((m) => m.id === location.mailboxId);
    return mailbox
      ? leavesList('done', { kind: 'mailbox', role: mailbox.role, id: mailbox.id })
      : false;
  }
  return false;
}

/** The largest page the list route serves. */
export const COLLECT_PAGE_SIZE = 200;

/**
 * Every conversation of a list, fetched page by page: the whole list on the
 * server, not only the rows the screen has loaded so far.
 */
export async function collectList(
  spec: ListSpec,
  signal?: AbortSignal,
): Promise<ConversationSummary[]> {
  const out: ConversationSummary[] = [];
  const seen = new Set<string>();
  let cursor: string | undefined;
  for (;;) {
    const page = await call('listConversations', {
      query: {
        ...spec,
        unread: spec.unread || undefined,
        starred: spec.starred || undefined,
        hasAttachment: spec.hasAttachment || undefined,
        cursor,
        limit: COLLECT_PAGE_SIZE,
      },
      signal,
    });
    let fresh = 0;
    for (const c of page.items) {
      if (seen.has(c.id)) continue;
      seen.add(c.id);
      out.push(c);
      fresh += 1;
    }
    // A page with nothing new means the cursor is not advancing: stop instead of looping.
    if (!page.nextCursor || fresh === 0) return out;
    cursor = page.nextCursor;
  }
}

/** True while a "Mark all done" is counting or running, so a second one cannot start. */
export const doneAllBusyStore = createStore(false);
export const useDoneAllBusy = () => useStore(doneAllBusyStore, (s) => s);

const FILTER_NAMES: Record<keyof Filters, string> = {
  unread: 'unread',
  starred: 'starred',
  hasAttachment: 'with attachments',
};

/** "unread, starred" for the filters that are on; empty when none is. */
export function activeFilterText(filters: Filters): string {
  return (Object.keys(FILTER_NAMES) as (keyof Filters)[])
    .filter((k) => filters[k])
    .map((k) => FILTER_NAMES[k])
    .join(', ');
}

export const conversationCount = (n: number): string =>
  n === 1 ? '1 conversation' : `${n.toLocaleString('en-US')} conversations`;
