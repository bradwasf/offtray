import type { Account, Mailbox, ViewId } from '@offtray/contracts';
import { AccountDot, IconButton } from '@offtray/ui';
import {
  AlarmClock,
  Archive,
  CalendarClock,
  ChevronDown,
  ChevronRight,
  ChevronsUp,
  CirclePause,
  CircleCheck,
  FileText,
  Folder,
  FolderPlus,
  Inbox,
  KeyRound,
  Layers,
  LoaderCircle,
  Mail,
  PanelLeftClose,
  Pin,
  Send,
  Settings,
  ShieldExclamationPoint,
  SquarePen,
  Tag,
  Trash,
  TriangleExclamationPoint,
  type LucideIcon,
} from 'lucide-react';
import { type ReactNode, useMemo, useState } from 'react';
import { useAccounts, useCounts, useMailboxes } from '../../api/queries';
import { cx } from '../../lib/cx';
import { isMacShell } from '../../lib/shell';
import {
  type Location,
  navigate,
  openCompose,
  sameLocation,
  setUi,
  toggleSidebar,
  useNav,
} from '../../state/app';
import type { LayoutMode } from '../layout/MailApp';
import { Wordmark } from '../../app/BootScreens';
import { byPosition, useFolders } from '../folders/api';
import '../folders/folders.css';
import { needsSignIn } from '../settings/reauthorizeShared';
import { ConnectionStatus } from './ConnectionStatus';

interface ViewDef {
  view: ViewId;
  label: string;
  icon: LucideIcon;
  /** Only shown when it has something in it. */
  optional?: boolean;
  secondary?: boolean;
}

const VIEWS: ViewDef[] = [
  { view: 'inbox', label: 'Inbox', icon: Inbox },
  { view: 'unread', label: 'Unread', icon: Mail },
  { view: 'priority', label: 'Priority', icon: ChevronsUp, optional: true },
  { view: 'pinned', label: 'Pinned', icon: Pin },
  { view: 'snoozed', label: 'Snoozed', icon: AlarmClock },
  { view: 'done', label: 'Done', icon: CircleCheck },
  { view: 'drafts', label: 'Drafts', icon: FileText },
  { view: 'scheduled', label: 'Scheduled', icon: CalendarClock, optional: true },
  { view: 'sent', label: 'Sent', icon: Send },
  { view: 'junk', label: 'Junk', icon: ShieldExclamationPoint, secondary: true },
  { view: 'trash', label: 'Trash', icon: Trash, secondary: true },
  { view: 'all', label: 'All Mail', icon: Layers, secondary: true },
];

/** Counts are unread counts; for these views a badge would mislead, so they show none. */
const UNCOUNTED = new Set<ViewId>(['sent', 'done', 'all', 'trash', 'junk']);
/** Views where the number of items reads better than an unread count. */
const TOTALED = new Set<ViewId>(['drafts', 'snoozed', 'scheduled', 'pinned']);

type Counts = ReturnType<typeof useCounts>['data'];

function badgeFor(view: ViewId, counts: Counts): { count: number; total: boolean } {
  if (UNCOUNTED.has(view) || !counts) return { count: 0, total: false };
  const total = counts.totals?.[view];
  if (TOTALED.has(view) && total !== undefined) return { count: total, total: true };
  return { count: counts.unified[view] ?? 0, total: false };
}

export function Sidebar({ visible, mode }: { visible: boolean; mode: LayoutMode }) {
  const counts = useCounts().data;
  const { data: accounts } = useAccounts();
  const { data: mailboxes } = useMailboxes();
  const hasAccounts = (accounts?.length ?? 0) > 0;
  const { data: folders } = useFolders(hasAccounts);
  const location = useNav((s) => s.location);
  const [moreOpen, setMoreOpen] = useState(false);

  const go = (l: Location) => {
    navigate(l);
    if (mode !== 'wide') setUi({ drawer: false });
  };

  const views = VIEWS.filter(
    (v) =>
      !v.optional ||
      badgeFor(v.view, counts).count > 0 ||
      (location.kind === 'view' && location.view === v.view),
  );

  return (
    <nav
      className="sidebar"
      aria-label="Mailboxes"
      data-visible={visible}
      hidden={!visible && mode !== 'wide' ? true : undefined}
    >
      <div data-tauri-drag-region="" className="pane-header sidebar__header">
        {!isMacShell() ? (
          <span className="sidebar__app-name">
            <Wordmark size="sm" />
          </span>
        ) : (
          <span />
        )}
        <div className="sidebar__header-actions">
          <IconButton label="New message" shortcut="C" onClick={() => openCompose({ kind: 'new' })}>
            <SquarePen />
          </IconButton>
          <IconButton
            label="Hide sidebar"
            shortcut={isMacShell() ? '⌘\\' : undefined}
            onClick={() => (mode === 'wide' ? toggleSidebar() : setUi({ drawer: false }))}
          >
            <PanelLeftClose />
          </IconButton>
        </div>
      </div>

      <div className="sidebar__scroll">
        <ul className="nav-list" aria-label="Views">
          {views
            .filter((v) => !v.secondary)
            .map((v) => (
              <NavItem
                key={v.view}
                icon={<v.icon />}
                label={v.label}
                {...badgeFor(v.view, counts)}
                emphasize={v.view === 'inbox'}
                current={sameLocation(location, { kind: 'view', view: v.view })}
                onClick={() => go({ kind: 'view', view: v.view })}
              />
            ))}
          <li>
            <button
              type="button"
              className="nav-item nav-item--muted"
              aria-expanded={moreOpen}
              onClick={() => setMoreOpen((o) => !o)}
            >
              <span className="nav-item__icon" aria-hidden="true">
                {moreOpen ? <ChevronDown /> : <ChevronRight />}
              </span>
              <span className="nav-item__label">More</span>
            </button>
          </li>
          {moreOpen ||
          views.some((v) => v.secondary && sameLocation(location, { kind: 'view', view: v.view }))
            ? views
                .filter((v) => v.secondary)
                .map((v) => (
                  <NavItem
                    key={v.view}
                    icon={<v.icon />}
                    label={v.label}
                    {...badgeFor(v.view, counts)}
                    current={sameLocation(location, { kind: 'view', view: v.view })}
                    onClick={() => go({ kind: 'view', view: v.view })}
                  />
                ))
            : null}
        </ul>

        {hasAccounts ? (
          <section className="sidebar__section" aria-labelledby="folders-heading">
            <div className="sidebar__heading-row">
              <h2 id="folders-heading" className="sidebar__heading">
                Folders
              </h2>
              {folders && folders.length > 0 ? (
                <IconButton
                  size="sm"
                  label="New folder"
                  onClick={() => setUi({ folderEdit: { folderId: null } })}
                >
                  <FolderPlus />
                </IconButton>
              ) : null}
            </div>
            <ul className="nav-list" aria-label="Folders">
              {byPosition(folders ?? []).map((f) => (
                <NavItem
                  key={f.id}
                  icon={<Folder />}
                  folderColor={f.colorIndex}
                  label={f.name}
                  count={counts?.folders?.[f.id] ?? 0}
                  title={f.skipInbox ? `${f.name} · hidden from Inbox` : undefined}
                  current={sameLocation(location, { kind: 'folder', folderId: f.id })}
                  onClick={() => go({ kind: 'folder', folderId: f.id })}
                />
              ))}
              {folders && folders.length === 0 ? (
                <li>
                  <button
                    type="button"
                    className="nav-item nav-item--muted"
                    onClick={() => setUi({ folderEdit: { folderId: null } })}
                  >
                    <span className="nav-item__icon" aria-hidden="true">
                      <FolderPlus />
                    </span>
                    <span className="nav-item__label">New folder</span>
                  </button>
                </li>
              ) : null}
            </ul>
          </section>
        ) : null}

        {accounts && accounts.length > 0 ? (
          <section className="sidebar__section" aria-labelledby="accounts-heading">
            <h2 id="accounts-heading" className="sidebar__heading">
              Accounts
            </h2>
            {accounts.map((a) => (
              <AccountGroup
                key={a.id}
                account={a}
                mailboxes={(mailboxes ?? []).filter((m) => m.accountId === a.id)}
                unread={counts?.accounts[a.id] ?? 0}
                location={location}
                go={go}
              />
            ))}
          </section>
        ) : null}
      </div>

      <div className="sidebar__footer">
        <ConnectionStatus />
        <IconButton
          label="Settings"
          tooltip="top"
          onClick={() => setUi({ settings: 'appearance' })}
        >
          <Settings />
        </IconButton>
      </div>
    </nav>
  );
}

function NavItem({
  icon,
  label,
  count,
  total = false,
  current,
  onClick,
  emphasize,
  depth = 0,
  trailing,
  accountColor,
  folderColor,
  title,
}: {
  icon: ReactNode;
  label: string;
  count: number;
  /** The count is a number of items, not of unread ones. */
  total?: boolean;
  current: boolean;
  onClick: () => void;
  emphasize?: boolean;
  depth?: number;
  trailing?: ReactNode;
  accountColor?: number;
  /** An app-only folder's colour (a round dot, unlike an account's square). */
  folderColor?: number;
  title?: string;
}) {
  return (
    <li>
      <button
        type="button"
        className={cx('nav-item', current && 'is-current')}
        aria-current={current ? 'page' : undefined}
        onClick={onClick}
        title={title}
        style={depth ? { paddingLeft: 8 + depth * 14 } : undefined}
      >
        <span className="nav-item__icon" aria-hidden="true">
          {accountColor !== undefined ? (
            <AccountDot colorIndex={accountColor} shape="square" />
          ) : folderColor !== undefined ? (
            <AccountDot colorIndex={folderColor} />
          ) : (
            icon
          )}
        </span>
        <span className="nav-item__label" dir="auto">
          {label}
        </span>
        {trailing}
        {count > 0 ? (
          <span
            className={cx('nav-item__count', emphasize && 'is-strong', total && 'is-total')}
            aria-label={total ? `${count} ${count === 1 ? 'item' : 'items'}` : `${count} unread`}
          >
            {count > 999 ? '999+' : count}
          </span>
        ) : null}
      </button>
    </li>
  );
}

/* --------------------------------------------------------------- accounts */

const ROLE_ORDER = ['inbox', 'drafts', 'sent', 'archive', 'all', 'junk', 'trash'];

interface TreeNode {
  mailbox: Mailbox;
  children: TreeNode[];
}

function buildTree(mailboxes: Mailbox[]): TreeNode[] {
  const byId = new Map(mailboxes.map((m) => [m.id, { mailbox: m, children: [] as TreeNode[] }]));
  const roots: TreeNode[] = [];
  for (const node of byId.values()) {
    const parent = node.mailbox.parentId ? byId.get(node.mailbox.parentId) : undefined;
    (parent ? parent.children : roots).push(node);
  }
  const rank = (m: Mailbox) => (m.role ? ROLE_ORDER.indexOf(m.role) : 100);
  const sort = (nodes: TreeNode[]) => {
    nodes.sort(
      (a, b) => rank(a.mailbox) - rank(b.mailbox) || a.mailbox.name.localeCompare(b.mailbox.name),
    );
    nodes.forEach((n) => sort(n.children));
  };
  sort(roots);
  return roots;
}

function SyncBadge({ account }: { account: Account }) {
  const s = account.sync;
  const info: Record<string, { icon: ReactNode; text: string; tone: string } | undefined> = {
    initial: {
      icon: <LoaderCircle className="spin" />,
      text: s.progress?.total ? `Syncing ${s.progress.done} of ${s.progress.total}` : 'Syncing',
      tone: 'muted',
    },
    incremental: { icon: <LoaderCircle className="spin" />, text: 'Syncing', tone: 'muted' },
    backoff: {
      icon: <TriangleExclamationPoint />,
      text: s.errorMessage ?? 'Connection problem; retrying',
      tone: 'warning',
    },
    auth_required: {
      icon: <KeyRound />,
      text: 'Sign-in needed: re-authorise in Settings › Accounts',
      tone: 'danger',
    },
    error: {
      icon: <TriangleExclamationPoint />,
      text: s.errorMessage ?? 'Sync error',
      tone: 'danger',
    },
    paused: { icon: <CirclePause />, text: 'Sync paused', tone: 'muted' },
  };
  const i = info[s.phase];
  if (!i) return null;
  return (
    <span className={`sync-badge sync-badge--${i.tone}`} title={i.text}>
      <span aria-hidden="true">{i.icon}</span>
      <span className="ui-visually-hidden">{i.text}</span>
    </span>
  );
}

function AccountGroup({
  account,
  mailboxes,
  unread,
  location,
  go,
}: {
  account: Account;
  mailboxes: Mailbox[];
  unread: number;
  location: Location;
  go: (l: Location) => void;
}) {
  const [open, setOpen] = useState(false);
  const tree = useMemo(() => buildTree(mailboxes), [mailboxes]);
  const icon = (m: Mailbox) => {
    const map: Record<string, LucideIcon> = {
      inbox: Inbox,
      drafts: FileText,
      sent: Send,
      archive: Archive,
      all: Layers,
      junk: ShieldExclamationPoint,
      trash: Trash,
    };
    const I = m.role ? (map[m.role] ?? Folder) : m.kind === 'label' ? Tag : Folder;
    return <I />;
  };
  const renderNode = (n: TreeNode, depth: number): ReactNode => (
    <FolderNode
      key={n.mailbox.id}
      node={n}
      depth={depth}
      location={location}
      go={go}
      icon={icon}
      renderNode={renderNode}
    />
  );
  const current = sameLocation(location, { kind: 'view', view: 'inbox', accountId: account.id });
  return (
    <div className="account-group">
      <div className={cx('account-row', current && 'is-current')}>
        <button
          type="button"
          className="account-row__toggle"
          aria-expanded={open}
          aria-label={`${open ? 'Collapse' : 'Expand'} ${account.displayName} folders`}
          onClick={() => setOpen((o) => !o)}
        >
          {open ? <ChevronDown /> : <ChevronRight />}
        </button>
        <button
          type="button"
          className="account-row__main"
          aria-current={current ? 'page' : undefined}
          title={account.emailAddress}
          onClick={() => go({ kind: 'view', view: 'inbox', accountId: account.id })}
        >
          <AccountDot colorIndex={account.colorIndex} shape="square" />
          <span className="account-row__name" dir="auto">
            {account.displayName}
          </span>
          <SyncBadge account={account} />
          {unread > 0 ? (
            <span className="nav-item__count" aria-label={`${unread} unread`}>
              {unread}
            </span>
          ) : null}
        </button>
        {needsSignIn(account) ? (
          <IconButton
            size="sm"
            className="account-row__reauth"
            label={`Re-authorise ${account.displayName}`}
            onClick={() => setUi({ settings: 'accounts', reauthAccountId: account.id })}
          >
            <KeyRound />
          </IconButton>
        ) : null}
      </div>
      {open ? (
        <ul className="nav-list nav-list--tree">{tree.map((n) => renderNode(n, 1))}</ul>
      ) : null}
    </div>
  );
}

function FolderNode({
  node,
  depth,
  location,
  go,
  icon,
  renderNode,
}: {
  node: TreeNode;
  depth: number;
  location: Location;
  go: (l: Location) => void;
  icon: (m: Mailbox) => ReactNode;
  renderNode: (n: TreeNode, depth: number) => ReactNode;
}) {
  const m = node.mailbox;
  const current = location.kind === 'mailbox' && location.mailboxId === m.id;
  return (
    <>
      <NavItem
        icon={icon(m)}
        label={m.name}
        count={m.role === 'sent' || m.role === 'trash' || m.role === 'all' ? 0 : m.unreadCount}
        current={current}
        depth={depth}
        onClick={() =>
          m.selectable
            ? go({ kind: 'mailbox', mailboxId: m.id, accountId: m.accountId })
            : undefined
        }
      />
      {node.children.map((c) => renderNode(c, depth + 1))}
    </>
  );
}
