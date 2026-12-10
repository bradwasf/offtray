import * as ContextMenu from '@radix-ui/react-context-menu';
import type { ConversationId, ConversationSummary } from '@offtray/contracts';
import { Button } from '@offtray/ui';
import { useVirtualizer } from '@tanstack/react-virtual';
import {
  CircleCheck,
  CloudOff,
  Inbox,
  Search,
  SquarePen,
  TriangleExclamationPoint,
} from 'lucide-react';
import {
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from 'react';
import { errorMessage, isApiError } from '../../api/client';
import { connectionStore } from '../../api/events';
import {
  type ListSpec,
  useAccounts,
  useConversationList,
  useCounts,
  useMailboxes,
  usePrefs,
  useSearchResults,
} from '../../api/queries';
import { useStore } from '../../lib/store';
import { dateGroup } from '../../lib/time';
import {
  clearSelection,
  listOrderStore,
  NO_FILTERS,
  navStore,
  openCompose,
  openConversation,
  selectAll,
  selectionStore,
  selectRange,
  setActive,
  setUi,
  toggleSelected,
  useLayout,
  useNav,
  useSelection,
} from '../../state/app';
import { canAll, triage } from '../commands/commands';
import { useCommands } from '../commands/CommandsProvider';
import type { LayoutMode } from '../layout/MailApp';
import { listSpecFor } from '../triage/doneAll';
import { ContextMenuItems, conversationMenu } from '../triage/menuModel';
import { ConversationRow, type QuickAction } from './ConversationRow';
import { ListHeader, locationTitle } from './ListHeader';
import { useFolders } from '../folders/api';
import { DraftsPanel, OutboxPanel } from './OutboxPanel';

type Item =
  | { type: 'header'; key: string; label: string }
  | { type: 'row'; conv: ConversationSummary; index: number };

function useMinuteClock(): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = setInterval(() => setNow(Date.now()), 30_000);
    return () => clearInterval(t);
  }, []);
  return now;
}

export function ConversationList({ mode }: { mode: LayoutMode }) {
  const location = useNav((s) => s.location);
  const filters = useNav((s) => s.filters);
  const openId = useNav((s) => s.openId);
  const activeId = useNav((s) => s.activeId);
  const checked = useSelection((s) => s.ids);
  const prefs = usePrefs();
  const { ctx } = useCommands();
  const { data: accounts = [] } = useAccounts();
  const { data: mailboxes = [] } = useMailboxes();
  const { data: folders = [] } = useFolders();
  const counts = useCounts().data;
  const connection = useStore(connectionStore, (s) => s.status);
  const now = useMinuteClock();
  const scrollRef = useRef<HTMLDivElement>(null);
  const [menuIds, setMenuIds] = useState<ConversationId[]>([]);
  const sidebarCollapsed = useLayout((s) => s.sidebarCollapsed);
  // Navigation is a drawer (or hidden): compose needs its own button.
  const fab = mode !== 'wide' || sidebarCollapsed;
  // One pane at a time: the list is hidden while a conversation is open.
  const hidden = mode === 'narrow' && openId !== null;

  const spec: ListSpec = useMemo(() => listSpecFor(location, filters) ?? {}, [location, filters]);

  const isSearch = location.kind === 'search';
  const list = useConversationList(spec, !isSearch);
  const search = useSearchResults(
    isSearch ? location.q : '',
    isSearch ? location.accountId : undefined,
  );
  const q = isSearch ? search : list;

  const convs = useMemo(() => q.data?.pages.flatMap((p) => p.items) ?? [], [q.data]);
  const order = useMemo(() => convs.map((c) => c.id), [convs]);
  useEffect(() => listOrderStore.set(order), [order]);

  const items: Item[] = useMemo(() => {
    const out: Item[] = [];
    let group = '';
    const showGroups = !isSearch || true;
    convs.forEach((conv, index) => {
      if (showGroups) {
        const g = dateGroup(conv.lastMessageAt, new Date(now), prefs.timezone);
        if (g.key !== group) {
          group = g.key;
          out.push({ type: 'header', key: `h-${g.key}-${index}`, label: g.label });
        }
      }
      out.push({ type: 'row', conv, index });
    });
    return out;
  }, [convs, isSearch, now, prefs.timezone]);

  const accountMap = useMemo(() => new Map(accounts.map((a) => [a.id, a])), [accounts]);
  const selfAddresses = useMemo(
    () =>
      new Set(
        accounts
          .flatMap((a) => [a.emailAddress, ...a.identities.map((i) => i.address)])
          .map((s) => s.toLowerCase()),
      ),
    [accounts],
  );
  const showAccount =
    accounts.length > 1 &&
    !(location.kind === 'mailbox' || (location.kind === 'view' && location.accountId));

  const virtualizer = useVirtualizer({
    count: items.length + (q.hasNextPage ? 1 : 0),
    getScrollElement: () => scrollRef.current,
    estimateSize: (i) => (items[i]?.type === 'header' ? 30 : prefs.density === 'compact' ? 54 : 78),
    getItemKey: (i) => {
      const it = items[i];
      return it ? (it.type === 'header' ? it.key : it.conv.id) : 'loader';
    },
    overscan: 8,
  });

  const virtualItems = virtualizer.getVirtualItems();
  const lastIndex = virtualItems.at(-1)?.index ?? 0;
  useEffect(() => {
    if (q.hasNextPage && !q.isFetchingNextPage && lastIndex >= items.length - 12)
      void q.fetchNextPage();
  }, [lastIndex, items.length, q]);

  // Reset scroll when the list changes.
  useEffect(() => {
    scrollRef.current?.scrollTo({ top: 0 });
  }, [location, filters]);

  // Keep the keyboard cursor visible.
  useEffect(() => {
    const id = activeId ?? openId;
    if (!id) return;
    const i = items.findIndex((it) => it.type === 'row' && it.conv.id === id);
    if (i >= 0) virtualizer.scrollToIndex(i, { align: 'auto' });
  }, [activeId, openId, items, virtualizer]);

  // Phones: the list stays laid out (invisible) under an open conversation,
  // so its scroll position survives; the focus comes back to it with the list.
  const wasHidden = useRef(hidden);
  useEffect(() => {
    const returning = wasHidden.current && !hidden;
    wasHidden.current = hidden;
    if (returning) scrollRef.current?.focus({ preventScroll: true });
  }, [hidden]);

  const onRowClick = useCallback(
    (e: MouseEvent, id: ConversationId) => {
      if (e.metaKey || e.ctrlKey) {
        toggleSelected(id);
        setActive(id);
      } else if (e.shiftKey) {
        selectRange(id, listOrderStore.get());
        setActive(id);
      } else {
        clearSelection();
        openConversation(id);
        if (mode !== 'narrow') scrollRef.current?.focus({ preventScroll: true });
      }
    },
    [mode],
  );

  const onQuickAction = useCallback(
    (id: ConversationId, action: QuickAction) => {
      if (action === 'snooze') return setUi({ picker: { type: 'snooze', ids: [id] } });
      const c = listOrderStore.get().includes(id) ? convs.find((x) => x.id === id) : undefined;
      if (action === 'star')
        return void triage(ctx, { type: c?.starred ? 'unstar' : 'star', ids: [id] });
      if (action === 'toggle_read')
        return void triage(ctx, {
          type: (c?.unreadCount ?? 0) > 0 ? 'mark_read' : 'mark_unread',
          ids: [id],
        });
      void triage(ctx, { type: action, ids: [id] });
    },
    [ctx, convs],
  );

  const moveActive = (delta: number, extend: boolean) => {
    const ids = listOrderStore.get();
    if (ids.length === 0) return;
    const { activeId: a, openId: o } = navStore.get();
    const cur = a ?? o;
    const i = cur ? ids.indexOf(cur) : -1;
    const next = ids[Math.max(0, Math.min(ids.length - 1, i < 0 ? 0 : i + delta))];
    if (!next) return;
    if (extend) {
      if (selectionStore.get().ids.size === 0 && cur) toggleSelected(cur);
      selectRange(next, ids);
    }
    // In two- and three-pane layouts the reader follows the cursor once something is open.
    if (!extend && o && mode !== 'narrow' && selectionStore.get().ids.size === 0)
      openConversation(next);
    else setActive(next);
  };

  const onKeyDown = (e: KeyboardEvent<HTMLDivElement>) => {
    if (e.target !== e.currentTarget) return;
    const mod = e.metaKey || e.ctrlKey;
    switch (e.key) {
      case 'ArrowDown':
        moveActive(1, e.shiftKey);
        break;
      case 'ArrowUp':
        moveActive(-1, e.shiftKey);
        break;
      case 'PageDown':
        moveActive(10, e.shiftKey);
        break;
      case 'PageUp':
        moveActive(-10, e.shiftKey);
        break;
      case 'Home':
        moveActive(-1e9, e.shiftKey);
        break;
      case 'End':
        moveActive(1e9, e.shiftKey);
        break;
      case 'Enter': {
        const a = navStore.get().activeId;
        if (a) openConversation(a);
        break;
      }
      case ' ': {
        const a = navStore.get().activeId ?? navStore.get().openId;
        if (a) toggleSelected(a);
        break;
      }
      case 'a':
        if (!mod) return;
        selectAll(listOrderStore.get());
        break;
      default:
        return;
    }
    e.preventDefault();
    e.stopPropagation();
  };

  // Focus from a pointer press must not move the keyboard cursor to the first row: that
  // scrolls the list to the top between mousedown and mouseup and the click is lost.
  const pointerFocus = useRef(false);
  const onFocus = () => {
    if (pointerFocus.current) {
      pointerFocus.current = false;
      return;
    }
    const { activeId: a, openId: o } = navStore.get();
    const first = listOrderStore.get()[0];
    if (!a && !o && first) setActive(first);
  };

  const { title, context } = locationTitle(location, accounts, mailboxes, folders);
  const unread =
    location.kind === 'folder'
      ? (counts?.folders?.[location.folderId] ?? 0)
      : location.kind === 'view' && !location.accountId
        ? (counts?.unified[location.view] ?? 0)
        : location.kind === 'view' && location.accountId && location.view === 'inbox'
          ? (counts?.accounts[location.accountId] ?? 0)
          : 0;
  const activeDescendant =
    activeId && order.includes(activeId)
      ? `conv-${activeId}`
      : openId && order.includes(openId)
        ? `conv-${openId}`
        : undefined;
  const hasFilters = filters.unread || filters.starred || filters.hasAttachment;

  let body: ReactNode = null;
  if (q.isPending && (isSearch ? location.q.trim().length > 0 : true)) {
    body = <SkeletonRows density={prefs.density} />;
  } else if (q.isError && convs.length === 0) {
    const offline = isApiError(q.error) && q.error.isNetwork;
    body = (
      <EmptyState
        icon={offline ? <CloudOff /> : <TriangleExclamationPoint />}
        title={offline ? 'Can’t reach the mail server' : 'Couldn’t load conversations'}
        body={
          offline
            ? 'Your mail will appear again as soon as the connection is back.'
            : errorMessage(q.error)
        }
        action={
          <Button size="sm" onClick={() => void q.refetch()}>
            Try again
          </Button>
        }
      />
    );
  } else if (convs.length === 0) {
    body = isSearch ? (
      <EmptyState
        icon={<Search />}
        title={`No results for “${location.q}”`}
        body="Try fewer words, or a filter such as from: or has:attachment."
      />
    ) : hasFilters ? (
      <EmptyState
        icon={<Inbox />}
        title="Nothing matches these filters"
        body="Conversations that don’t match are still here."
        action={
          <Button size="sm" onClick={() => navStore.set((s) => ({ ...s, filters: NO_FILTERS }))}>
            Clear filters
          </Button>
        }
      />
    ) : location.kind === 'view' && location.view === 'inbox' ? (
      <EmptyState
        icon={<CircleCheck />}
        title="Inbox clear"
        body="Nothing needs you right now. New mail will appear here."
        tone="calm"
      />
    ) : (
      <EmptyState
        icon={<Inbox />}
        title={`Nothing in ${title}`}
        body={
          EMPTY_HINTS[location.kind === 'view' ? location.view : location.kind] ??
          'Conversations will appear here.'
        }
      />
    );
  }

  return (
    <section className="list-pane" aria-label="Conversation list" data-fab={fab || undefined}>
      <ListHeader
        mode={mode}
        title={title}
        context={context}
        unread={unread}
        search={isSearch ? search.data?.pages[0] : undefined}
      />
      {connection === 'stale' || connection === 'disconnected' ? (
        <div className="list-offline" role="note">
          <CloudOff aria-hidden="true" />
          Showing saved mail. Changes will sync when the connection is back.
        </div>
      ) : null}
      {location.kind === 'view' &&
      (location.view === 'drafts' || location.view === 'scheduled' || location.view === 'sent') ? (
        <OutboxPanel view={location.view} />
      ) : null}
      {location.kind === 'view' && location.view === 'drafts' ? <DraftsPanel /> : null}
      <ContextMenu.Root
        onOpenChange={(open) => {
          if (!open) return;
        }}
      >
        <ContextMenu.Trigger asChild>
          <div
            ref={scrollRef}
            id="conversation-list"
            className="list-scroll"
            role="listbox"
            aria-label={`${title} conversations`}
            aria-multiselectable="true"
            aria-activedescendant={activeDescendant}
            aria-busy={q.isFetching ? true : undefined}
            tabIndex={0}
            onKeyDown={onKeyDown}
            onPointerDown={() => {
              pointerFocus.current = true;
              setTimeout(() => {
                pointerFocus.current = false;
              }, 0);
            }}
            onFocus={onFocus}
            onContextMenu={(e) => {
              const row = (e.target as Element).closest<HTMLElement>('[data-id]');
              const id = (row?.dataset.id ??
                navStore.get().activeId ??
                navStore.get().openId) as ConversationId | null;
              const sel = selectionStore.get().ids;
              if (!id) {
                e.preventDefault();
                return;
              }
              setMenuIds(sel.has(id) ? [...sel] : [id]);
              if (!sel.has(id)) setActive(id);
            }}
          >
            {body ?? (
              <div className="list-inner" style={{ height: virtualizer.getTotalSize() }}>
                {virtualItems.map((v) => {
                  const it = items[v.index];
                  return (
                    <div
                      key={v.key}
                      data-index={v.index}
                      ref={virtualizer.measureElement}
                      className="list-item"
                      style={{ transform: `translateY(${v.start}px)` }}
                      role={it?.type === 'row' ? 'presentation' : undefined}
                      aria-hidden={it?.type === 'row' ? undefined : true}
                    >
                      {!it ? (
                        <div className="list-loader">Loading more…</div>
                      ) : it.type === 'header' ? (
                        <div className="list-group">{it.label}</div>
                      ) : (
                        <ConversationRow
                          conv={it.conv}
                          index={it.index}
                          setSize={q.hasNextPage ? -1 : convs.length}
                          active={(activeId ?? openId) === it.conv.id}
                          open={openId === it.conv.id}
                          checked={checked.has(it.conv.id)}
                          selectionMode={checked.size > 0}
                          accountColor={
                            showAccount
                              ? (accountMap.get(it.conv.accountId)?.colorIndex ?? 0)
                              : null
                          }
                          accountName={accountMap.get(it.conv.accountId)?.displayName ?? null}
                          selfAddresses={selfAddresses}
                          now={now}
                          timeZone={prefs.timezone}
                          canDone={accountMap.get(it.conv.accountId)?.capabilities.archive ?? true}
                          onRowClick={onRowClick}
                          onQuickAction={onQuickAction}
                          onToggleCheck={toggleSelected}
                        />
                      )}
                    </div>
                  );
                })}
              </div>
            )}
          </div>
        </ContextMenu.Trigger>
        <ContextMenu.Portal>
          <ContextMenu.Content className="menu" collisionPadding={8}>
            {menuIds.length > 1 ? (
              <ContextMenu.Label className="menu__heading">
                {menuIds.length} conversations
              </ContextMenu.Label>
            ) : null}
            <ContextMenuItems entries={conversationMenu(ctx, menuIds, prefs)} />
          </ContextMenu.Content>
        </ContextMenu.Portal>
      </ContextMenu.Root>
      <span className="ui-visually-hidden" aria-live="polite">
        {checked.size > 0 ? `${checked.size} selected` : ''}
      </span>
      {fab ? (
        <button
          type="button"
          className="compose-fab"
          aria-label="New message"
          title="New message (C)"
          onClick={() => openCompose({ kind: 'new' })}
        >
          <SquarePen aria-hidden="true" />
        </button>
      ) : null}
    </section>
  );
}

const EMPTY_HINTS: Partial<Record<string, string>> = {
  snoozed: 'Snoozed conversations come back to the inbox at the time you choose.',
  pinned: 'Pin conversations you want to keep at hand. Pins are kept by this app only.',
  done: 'Mark conversations done to clear them from the inbox. Nothing is deleted.',
  drafts: 'Messages you start and don’t send are kept here.',
  scheduled: 'Messages scheduled to send later wait here.',
  priority: 'Conversations you mark as high priority appear here.',
  junk: 'Nothing has been marked as junk.',
  trash: 'Trash is empty.',
  folder:
    'Move conversations here with Move to folder (Shift V), or add a rule so new mail lands here on its own.',
};

function EmptyState({
  icon,
  title,
  body,
  action,
  tone,
}: {
  icon: ReactNode;
  title: string;
  body: string;
  action?: ReactNode;
  tone?: 'calm';
}) {
  return (
    <div className={tone === 'calm' ? 'empty empty--calm' : 'empty'} role="status">
      <span className="empty__icon" aria-hidden="true">
        {icon}
      </span>
      <p className="empty__title" dir="auto">
        {title}
      </p>
      <p className="empty__body">{body}</p>
      {action}
    </div>
  );
}

function SkeletonRows({ density }: { density: 'comfortable' | 'compact' }) {
  return (
    <div className="skeleton" aria-hidden="true">
      {Array.from({ length: 9 }, (_, i) => (
        <div key={i} className="skeleton__row" data-density={density}>
          <span style={{ width: `${30 + ((i * 17) % 30)}%` }} />
          <span style={{ width: `${55 + ((i * 23) % 35)}%` }} />
          {density === 'comfortable' ? (
            <span style={{ width: `${70 + ((i * 11) % 25)}%` }} />
          ) : null}
        </div>
      ))}
    </div>
  );
}

export { canAll };
