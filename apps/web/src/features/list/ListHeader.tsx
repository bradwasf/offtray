import * as DropdownMenu from '@radix-ui/react-dropdown-menu';
import type { Account, Folder, Mailbox, SearchPage, ViewId } from '@offtray/contracts';
import { Button, IconButton, Spinner } from '@offtray/ui';
import {
  AlarmClock,
  Check,
  CheckCheck,
  CircleCheck,
  Ellipsis,
  FolderInput,
  ListFilter,
  Mail,
  PanelLeft,
  Star,
  Trash,
  X,
} from 'lucide-react';
import { useCallback, useState } from 'react';
import { useMailboxes, usePrefs } from '../../api/queries';
import { useStore } from '../../lib/store';
import { cx } from '../../lib/cx';
import { formatListTime } from '../../lib/time';
import {
  clearSelection,
  type Filters,
  listOrderStore,
  type Location,
  NO_FILTERS,
  navStore,
  selectAll,
  setUi,
  toggleFilter,
  toggleSidebar,
  useLayout,
  useNav,
  useSelection,
} from '../../state/app';
import { canAll, doneAll, triage } from '../commands/commands';
import { useCommands } from '../commands/CommandsProvider';
import type { LayoutMode } from '../layout/MailApp';
import { confirmAction } from '../overlays/Confirm';
import { canDoneAll, useDoneAllBusy } from '../triage/doneAll';
import { DropdownMenuItems, conversationMenu } from '../triage/menuModel';
import { SearchBox } from './SearchBox';
import { FolderHeaderMenu } from '../folders/FolderHeaderMenu';

const VIEW_TITLES: Record<ViewId, string> = {
  inbox: 'Inbox',
  unread: 'Unread',
  priority: 'Priority',
  pinned: 'Pinned',
  snoozed: 'Snoozed',
  done: 'Done',
  drafts: 'Drafts',
  scheduled: 'Scheduled',
  sent: 'Sent',
  junk: 'Junk',
  trash: 'Trash',
  all: 'All Mail',
};

export function locationTitle(
  l: Location,
  accounts: Account[],
  mailboxes: Mailbox[],
  folders: readonly Folder[] = [],
): { title: string; context: string | null } {
  const acct = (id?: string) => accounts.find((a) => a.id === id)?.displayName ?? null;
  if (l.kind === 'view') return { title: VIEW_TITLES[l.view], context: acct(l.accountId) };
  if (l.kind === 'mailbox') {
    const m = mailboxes.find((x) => x.id === l.mailboxId);
    return { title: m ? m.path.join(' / ') : 'Folder', context: acct(l.accountId) };
  }
  if (l.kind === 'folder') {
    const f = folders.find((x) => x.id === l.folderId);
    return { title: f?.name ?? 'Folder', context: f?.skipInbox ? 'Hidden from Inbox' : null };
  }
  return { title: 'Search', context: acct(l.accountId) };
}

/** Bulk destructive actions above this size ask first. */
export const BULK_CONFIRM_THRESHOLD = 25;

export function ListHeader({
  mode,
  title,
  context,
  unread,
  search,
}: {
  mode: LayoutMode;
  title: string;
  context: string | null;
  unread: number;
  search: SearchPage | undefined;
}) {
  const filters = useNav((s) => s.filters);
  const location = useNav((s) => s.location);
  const selected = useSelection((s) => s.ids);
  const collapsed = useLayout((s) => s.sidebarCollapsed);
  const [searching, setSearching] = useState(location.kind === 'search');
  const onSearchActive = useCallback((a: boolean) => setSearching(a), []);
  const prefs = usePrefs();
  const { ctx } = useCommands();
  const { data: mailboxes = [] } = useMailboxes();
  const listEmpty = useStore(listOrderStore, (ids) => ids.length === 0);
  const doneAllBusy = useDoneAllBusy();
  const activeFilters = (Object.keys(filters) as (keyof Filters)[]).filter((k) => filters[k]);
  const showSidebarButton = mode !== 'wide' || collapsed;
  const showDoneAll = canDoneAll(location, mailboxes);

  return (
    <header className="list-header">
      <div data-tauri-drag-region="" className="pane-header list-header__bar">
        {showSidebarButton ? (
          <IconButton
            label="Show sidebar"
            onClick={() => (mode === 'wide' ? toggleSidebar() : setUi({ drawer: true }))}
          >
            <PanelLeft />
          </IconButton>
        ) : null}
        {!searching ? (
          <h1 className="list-header__title">
            <span dir="auto">{title}</span>
            {context ? <span className="list-header__context">{context}</span> : null}
            {unread > 0 && location.kind !== 'search' ? (
              <span className="list-header__count">{unread} unread</span>
            ) : null}
          </h1>
        ) : null}
        <div className={cx('list-header__tools', searching && 'is-searching')}>
          <SearchBox onActiveChange={onSearchActive} />
          {showDoneAll && !searching ? (
            <IconButton
              label={doneAllBusy ? 'Marking all done…' : 'Mark all done'}
              disabled={listEmpty || doneAllBusy}
              aria-busy={doneAllBusy || undefined}
              onClick={() => void doneAll(ctx)}
            >
              {doneAllBusy ? <Spinner size={16} /> : <CheckCheck />}
            </IconButton>
          ) : null}
          {location.kind === 'folder' && !searching ? (
            <FolderHeaderMenu folderId={location.folderId} />
          ) : null}
          {location.kind !== 'search' ? (
            <DropdownMenu.Root>
              <DropdownMenu.Trigger asChild>
                <IconButton label="Filter" active={activeFilters.length > 0}>
                  <ListFilter />
                </IconButton>
              </DropdownMenu.Trigger>
              <DropdownMenu.Portal>
                <DropdownMenu.Content
                  className="menu"
                  align="end"
                  sideOffset={6}
                  collisionPadding={8}
                >
                  <DropdownMenu.Label className="menu__heading">Show only</DropdownMenu.Label>
                  {(
                    [
                      ['unread', 'Unread', 'shift+u'],
                      ['starred', 'Starred', 'shift+s'],
                      ['hasAttachment', 'With attachments', undefined],
                    ] as const
                  ).map(([key, label]) => (
                    <DropdownMenu.CheckboxItem
                      key={key}
                      className="menu__item menu__item--check"
                      checked={filters[key]}
                      onCheckedChange={() => toggleFilter(key)}
                      onSelect={(e) => e.preventDefault()}
                    >
                      <span className="menu__check" aria-hidden="true">
                        {filters[key] ? <Check /> : null}
                      </span>
                      <span className="menu__label">{label}</span>
                    </DropdownMenu.CheckboxItem>
                  ))}
                </DropdownMenu.Content>
              </DropdownMenu.Portal>
            </DropdownMenu.Root>
          ) : null}
        </div>
      </div>

      {activeFilters.length > 0 && location.kind !== 'search' && selected.size === 0 ? (
        <div className="list-header__chips" aria-label="Active filters">
          {activeFilters.map((k) => (
            <button
              key={k}
              type="button"
              className="chip"
              onClick={() => toggleFilter(k)}
              aria-label={`Remove filter ${FILTER_LABEL[k]}`}
            >
              {FILTER_LABEL[k]}
              <X aria-hidden="true" />
            </button>
          ))}
          {activeFilters.length > 1 ? (
            <button
              type="button"
              className="chip chip--plain"
              onClick={() => navStore.set((s) => ({ ...s, filters: NO_FILTERS }))}
            >
              Clear
            </button>
          ) : null}
        </div>
      ) : null}

      {location.kind === 'search' && search && selected.size === 0 ? (
        <SearchSummary page={search} timeZone={prefs.timezone} />
      ) : null}

      {selected.size > 0 ? <BulkBar count={selected.size} /> : null}
    </header>
  );
}

const FILTER_LABEL: Record<keyof Filters, string> = {
  unread: 'Unread',
  starred: 'Starred',
  hasAttachment: 'Attachments',
};

function SearchSummary({ page, timeZone }: { page: SearchPage; timeZone: string }) {
  const { interpreted, coverage } = page;
  return (
    <div className="search-summary">
      {interpreted.filters.length > 0 || interpreted.text ? (
        <div className="search-summary__chips" aria-label="Search understood as">
          {interpreted.filters.map((f) => (
            <span key={`${f.key}:${f.value}`} className="chip chip--static">
              <span className="chip__key">{f.key}</span>
              {f.value}
            </span>
          ))}
          {interpreted.text ? (
            <span className="chip chip--static">
              <span className="chip__key">text</span>
              {interpreted.text}
            </span>
          ) : null}
        </div>
      ) : null}
      {interpreted.warnings.map((w) => (
        <p key={w} className="search-summary__warning">
          {w}
        </p>
      ))}
      {!coverage.complete ? (
        <p className="search-summary__note">
          Searches mail stored on this server
          {coverage.oldestIndexedAt
            ? ` (since ${formatListTime(coverage.oldestIndexedAt, new Date(), timeZone)})`
            : ''}
          . Older mail isn’t included yet.
        </p>
      ) : null}
    </div>
  );
}

function BulkBar({ count }: { count: number }) {
  const { ctx } = useCommands();
  const prefs = usePrefs();
  const ids = [...useSelection((s) => s.ids)];
  const run = async (type: 'done' | 'trash' | 'spam' | 'mark_read' | 'star') => {
    if ((type === 'trash' || type === 'spam') && ids.length > BULK_CONFIRM_THRESHOLD) {
      const ok = await confirmAction({
        title:
          type === 'trash'
            ? `Move ${ids.length} conversations to Trash?`
            : `Move ${ids.length} conversations to Junk?`,
        body: 'You can undo this right after, or restore them from the folder later.',
        confirmLabel: type === 'trash' ? 'Move to Trash' : 'Move to Junk',
        tone: 'danger',
      });
      if (!ok) return;
    }
    clearSelection();
    void triage(ctx, { type, ids });
  };
  return (
    <div
      data-tauri-drag-region=""
      className="bulk-bar"
      role="toolbar"
      aria-label={`${count} selected`}
    >
      <span className="bulk-bar__count" aria-live="polite">
        {count} selected
      </span>
      <div className="bulk-bar__actions">
        <Button
          size="sm"
          variant="ghost"
          icon={<CircleCheck />}
          disabled={!canAll(ctx, ids, 'archive')}
          onClick={() => void run('done')}
        >
          Done
        </Button>
        <IconButton
          size="sm"
          label="Snooze"
          shortcut="H"
          onClick={() => setUi({ picker: { type: 'snooze', ids } })}
        >
          <AlarmClock />
        </IconButton>
        <IconButton
          size="sm"
          label="Move to…"
          shortcut="V"
          disabled={!canAll(ctx, ids, 'move')}
          onClick={() => setUi({ picker: { type: 'move', ids } })}
        >
          <FolderInput />
        </IconButton>
        <IconButton size="sm" label="Mark read" onClick={() => void run('mark_read')}>
          <Mail />
        </IconButton>
        <IconButton
          size="sm"
          label="Star"
          disabled={!canAll(ctx, ids, 'star')}
          onClick={() => void run('star')}
        >
          <Star />
        </IconButton>
        <IconButton
          size="sm"
          label="Move to Trash"
          disabled={!canAll(ctx, ids, 'trash')}
          onClick={() => void run('trash')}
        >
          <Trash />
        </IconButton>
        <DropdownMenu.Root>
          <DropdownMenu.Trigger asChild>
            <IconButton size="sm" label="More actions">
              <Ellipsis />
            </IconButton>
          </DropdownMenu.Trigger>
          <DropdownMenu.Portal>
            <DropdownMenu.Content className="menu" align="end" sideOffset={6} collisionPadding={8}>
              <DropdownMenuItems entries={conversationMenu(ctx, ids, prefs)} />
            </DropdownMenu.Content>
          </DropdownMenu.Portal>
        </DropdownMenu.Root>
      </div>
      <Button size="sm" variant="ghost" onClick={() => selectAll(listOrderStore.get())}>
        All
      </Button>
      <IconButton size="sm" label="Clear selection" shortcut="Esc" onClick={clearSelection}>
        <X />
      </IconButton>
    </div>
  );
}
