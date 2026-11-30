import type {
  Account,
  ConversationDetail,
  ConversationId,
  ConversationSummary,
  ShellCommand,
  ViewId,
} from '@offtray/contracts';
import type { QueryClient } from '@tanstack/react-query';
import { call } from '../../api/client';
import { forEachListCache, qk } from '../../api/queries';
import {
  clearSelection,
  focusSearch,
  listOrderStore,
  navigate,
  navStore,
  openCompose,
  openConversation,
  selectAll,
  selectionStore,
  setActive,
  setUi,
  toggleFilter,
  toggleSelected,
  toggleSidebar,
  uiStore,
} from '../../state/app';
import { dismissToast, latestUndo, showToast } from '../../state/toasts';
import { runTriage, type TriageRequest } from '../triage/triage';

export type CommandId =
  | 'compose'
  | 'search'
  | 'palette'
  | 'shortcuts'
  | 'settings'
  | 'reply'
  | 'reply_all'
  | 'forward'
  | 'done'
  | 'restore'
  | 'trash'
  | 'spam'
  | 'toggle_read'
  | 'toggle_star'
  | 'toggle_pin'
  | 'snooze'
  | 'move'
  | 'undo'
  | 'next'
  | 'previous'
  | 'open'
  | 'back'
  | 'select'
  | 'select_all'
  | 'toggle_sidebar'
  | 'refresh'
  | 'filter_unread'
  | 'filter_starred'
  | 'filter_attachments'
  | `go_${ViewId}`;

export type CommandSection = 'Conversation' | 'Navigate' | 'Go to' | 'App';

export interface Command {
  id: CommandId;
  label: string;
  section: CommandSection;
  /** Shortcut specs (see lib/keyboard). The first one is displayed. */
  keys: readonly string[];
  /** Searchable aliases for the palette. */
  aliases?: string;
  allowInEditable?: boolean;
  /** False hides it from the palette and makes its shortcut a no-op. */
  available: () => boolean;
  run: () => void;
}

export interface CommandContext {
  qc: QueryClient;
  accounts: () => Account[];
  afterTriage: () => 'next' | 'list';
}

/* ------------------------------------------------------------- targets */

export function triageTargets(): ConversationId[] {
  const sel = selectionStore.get().ids;
  if (sel.size > 0) return [...sel];
  const { openId, activeId } = navStore.get();
  const id = openId ?? activeId;
  return id ? [id] : [];
}

/** Looks up a conversation summary in any cached list or detail. */
export function findSummary(qc: QueryClient, id: ConversationId): ConversationSummary | undefined {
  const detail = qc.getQueryData<ConversationDetail>(qk.conversation(id));
  if (detail) return detail.conversation;
  let found: ConversationSummary | undefined;
  forEachListCache(qc, (_k, data) => {
    found ??= data.pages.flatMap((p) => p.items).find((c) => c.id === id);
    return undefined;
  });
  return found;
}

type CapabilityKey = 'archive' | 'trash' | 'spam' | 'move' | 'star';

const CAPABILITY_TEXT: Record<CapabilityKey, string> = {
  archive: 'has no archive, so Done isn’t available',
  trash: 'can’t move mail to Trash',
  spam: 'has no junk folder',
  move: 'can’t move mail between folders',
  star: 'doesn’t support stars',
};

/** Ids whose account supports a capability; explains the rest instead of faking it. */
function capable(
  ctx: CommandContext,
  ids: ConversationId[],
  key: CapabilityKey,
  announce = true,
): ConversationId[] {
  const accounts = new Map(ctx.accounts().map((a) => [a.id, a]));
  const ok: ConversationId[] = [];
  const blocked = new Set<string>();
  for (const id of ids) {
    const s = findSummary(ctx.qc, id);
    const acct = s ? accounts.get(s.accountId) : undefined;
    if (!acct || acct.capabilities[key]) ok.push(id);
    else blocked.add(acct.displayName);
  }
  if (announce && blocked.size > 0) {
    showToast({ tone: 'neutral', message: `${[...blocked].join(', ')} ${CAPABILITY_TEXT[key]}.` });
  }
  return ok;
}

export function canAll(ctx: CommandContext, ids: ConversationId[], key: CapabilityKey): boolean {
  return ids.length > 0 && capable(ctx, ids, key, false).length === ids.length;
}

/* ---------------------------------------------------------- navigation */

function neighbour(id: ConversationId, dir: 1 | -1): ConversationId | null {
  const order = listOrderStore.get();
  const i = order.indexOf(id);
  if (i < 0) return order[0] ?? null;
  return order[i + dir] ?? null;
}

export function step(dir: 1 | -1): void {
  const { openId, activeId } = navStore.get();
  const from = openId ?? activeId;
  const next = from ? neighbour(from, dir) : (listOrderStore.get()[0] ?? null);
  if (!next) return;
  if (openId) openConversation(next);
  else setActive(next);
}

/** Runs a triage action; when it removes the open conversation, follows the afterTriage preference. */
export async function triage(ctx: CommandContext, req: TriageRequest): Promise<void> {
  const { openId } = navStore.get();
  const leaving = ['done', 'trash', 'spam', 'snooze', 'move', 'restore', 'not_spam'].includes(
    req.type,
  );
  let after: ConversationId | null | undefined;
  if (leaving && openId && req.ids.includes(openId)) {
    const order = listOrderStore.get().filter((x) => x === openId || !req.ids.includes(x));
    const i = order.indexOf(openId);
    after = ctx.afterTriage() === 'next' ? (order[i + 1] ?? order[i - 1] ?? null) : null;
  }
  if (leaving) clearSelection();
  if (after !== undefined) openConversation(after);
  await runTriage(ctx.qc, req);
}

function lastMessage(ctx: CommandContext) {
  const { openId } = navStore.get();
  if (!openId) return null;
  const detail = ctx.qc.getQueryData<ConversationDetail>(qk.conversation(openId));
  if (!detail) return null;
  const msgs = detail.messages.filter((m) => !m.isDraft);
  return msgs[msgs.length - 1] ?? null;
}

const VIEW_KEYS: [ViewId, string, string][] = [
  ['inbox', 'Inbox', 'g i'],
  ['unread', 'Unread', 'g u'],
  ['priority', 'Priority', 'g p'],
  ['pinned', 'Pinned', 'g n'],
  ['snoozed', 'Snoozed', 'g z'],
  ['done', 'Done', 'g e'],
  ['drafts', 'Drafts', 'g d'],
  ['scheduled', 'Scheduled', 'g l'],
  ['sent', 'Sent', 'g s'],
  ['junk', 'Junk', 'g j'],
  ['trash', 'Trash', 'g t'],
  ['all', 'All Mail', 'g a'],
];

export function buildCommands(ctx: CommandContext): Command[] {
  const has = () => triageTargets().length > 0;
  const hasOpen = () => navStore.get().openId !== null;
  const always = () => true;
  const t = (type: TriageRequest['type'], cap?: CapabilityKey) => () => {
    const ids = cap ? capable(ctx, triageTargets(), cap) : triageTargets();
    if (ids.length) void triage(ctx, { type, ids });
  };
  const summaries = () =>
    triageTargets()
      .map((id) => findSummary(ctx.qc, id))
      .filter((s): s is ConversationSummary => !!s);
  const reply = (kind: 'reply' | 'reply_all' | 'forward') => () => {
    const m = lastMessage(ctx);
    if (m) openCompose({ kind, accountId: m.accountId, inReplyToMessageId: m.id });
  };

  const cmds: Command[] = [
    {
      id: 'compose',
      label: 'New message',
      section: 'Conversation',
      keys: ['c'],
      aliases: 'compose write new email',
      available: always,
      run: () => openCompose({ kind: 'new' }),
    },
    {
      id: 'reply',
      label: 'Reply',
      section: 'Conversation',
      keys: ['r'],
      available: hasOpen,
      run: reply('reply'),
    },
    {
      id: 'reply_all',
      label: 'Reply all',
      section: 'Conversation',
      keys: ['a'],
      available: hasOpen,
      run: reply('reply_all'),
    },
    {
      id: 'forward',
      label: 'Forward',
      section: 'Conversation',
      keys: ['f'],
      available: hasOpen,
      run: reply('forward'),
    },
    {
      id: 'done',
      label: 'Mark done',
      section: 'Conversation',
      keys: ['e'],
      aliases: 'archive done',
      available: has,
      run: t('done', 'archive'),
    },
    {
      id: 'restore',
      label: 'Move to Inbox',
      section: 'Conversation',
      keys: ['shift+i'],
      aliases: 'restore unarchive inbox',
      available: has,
      run: t('restore'),
    },
    {
      id: 'snooze',
      label: 'Snooze…',
      section: 'Conversation',
      keys: ['h'],
      aliases: 'remind later',
      available: has,
      run: () => setUi({ picker: { type: 'snooze', ids: triageTargets() } }),
    },
    {
      id: 'move',
      label: 'Move to…',
      section: 'Conversation',
      keys: ['v'],
      aliases: 'folder label file',
      available: has,
      run: () => {
        const ids = capable(ctx, triageTargets(), 'move');
        if (ids.length) setUi({ picker: { type: 'move', ids } });
      },
    },
    {
      id: 'trash',
      label: 'Move to Trash',
      section: 'Conversation',
      keys: ['#', 'delete', 'backspace'],
      aliases: 'delete remove',
      available: has,
      run: t('trash', 'trash'),
    },
    {
      id: 'spam',
      label: 'Move to Junk',
      section: 'Conversation',
      keys: ['!'],
      aliases: 'spam junk',
      available: has,
      run: t('spam', 'spam'),
    },
    {
      id: 'toggle_read',
      label: 'Mark read / unread',
      section: 'Conversation',
      keys: ['u'],
      available: has,
      run: () => {
        const ids = triageTargets();
        const anyUnread = summaries().some((s) => s.unreadCount > 0);
        void triage(ctx, { type: anyUnread ? 'mark_read' : 'mark_unread', ids });
      },
    },
    {
      id: 'toggle_star',
      label: 'Star / unstar',
      section: 'Conversation',
      keys: ['s'],
      aliases: 'flag',
      available: has,
      run: () => {
        const ids = capable(ctx, triageTargets(), 'star');
        if (!ids.length) return;
        const allStarred = summaries().every((s) => s.starred);
        void triage(ctx, { type: allStarred ? 'unstar' : 'star', ids });
      },
    },
    {
      id: 'toggle_pin',
      label: 'Pin / unpin',
      section: 'Conversation',
      keys: ['p'],
      aliases: 'pin keep top',
      available: has,
      run: () => {
        const allPinned = summaries().every((s) => s.pinned);
        void triage(ctx, { type: allPinned ? 'unpin' : 'pin', ids: triageTargets() });
      },
    },
    {
      id: 'undo',
      label: 'Undo',
      section: 'Conversation',
      keys: ['z', 'mod+z'],
      available: () => latestUndo() !== undefined,
      run: () => {
        const toast = latestUndo();
        if (!toast?.action) return;
        dismissToast(toast.id);
        void toast.action.run();
      },
    },
    {
      id: 'next',
      label: 'Next conversation',
      section: 'Navigate',
      keys: ['j'],
      available: always,
      run: () => step(1),
    },
    {
      id: 'previous',
      label: 'Previous conversation',
      section: 'Navigate',
      keys: ['k'],
      available: always,
      run: () => step(-1),
    },
    {
      id: 'open',
      label: 'Open conversation',
      section: 'Navigate',
      keys: ['o'],
      available: () => navStore.get().activeId !== null,
      run: () => openConversation(navStore.get().activeId),
    },
    {
      id: 'back',
      label: 'Close / back to list',
      section: 'Navigate',
      keys: ['escape'],
      available: always,
      run: () => {
        if (selectionStore.get().ids.size) return clearSelection();
        if (navStore.get().openId) return openConversation(null);
        const nav = navStore.get();
        if (nav.location.kind === 'search')
          navigate(nav.previous ?? { kind: 'view', view: 'inbox' });
      },
    },
    {
      id: 'select',
      label: 'Select / deselect',
      section: 'Navigate',
      keys: ['x'],
      available: () => navStore.get().activeId !== null || hasOpen(),
      run: () => {
        const { activeId, openId } = navStore.get();
        const id = activeId ?? openId;
        if (id) toggleSelected(id);
      },
    },
    {
      id: 'select_all',
      label: 'Select all in view',
      section: 'Navigate',
      keys: ['shift+a'],
      available: always,
      run: () => selectAll(listOrderStore.get()),
    },
    {
      id: 'search',
      label: 'Search',
      section: 'App',
      keys: ['/'],
      aliases: 'find',
      available: always,
      run: () => focusSearch(),
    },
    {
      id: 'palette',
      label: 'Command palette',
      section: 'App',
      keys: ['mod+k'],
      allowInEditable: true,
      available: always,
      run: () => setUi({ palette: !uiStore.get().palette }),
    },
    {
      id: 'shortcuts',
      label: 'Keyboard shortcuts',
      section: 'App',
      keys: ['?'],
      aliases: 'help keys',
      available: always,
      run: () => setUi({ shortcuts: true, palette: false }),
    },
    {
      id: 'settings',
      label: 'Settings',
      section: 'App',
      keys: ['mod+,'],
      aliases: 'preferences appearance accounts',
      available: always,
      run: () => setUi({ settings: 'appearance', palette: false }),
    },
    {
      id: 'toggle_sidebar',
      label: 'Toggle sidebar',
      section: 'App',
      keys: ['mod+\\'],
      available: always,
      run: () => {
        if (document.documentElement.dataset.layout === 'wide') toggleSidebar();
        else setUi({ drawer: !uiStore.get().drawer });
      },
    },
    {
      id: 'refresh',
      label: 'Check for new mail',
      section: 'App',
      keys: ['shift+r'],
      aliases: 'sync refresh reload',
      available: always,
      run: () => {
        for (const a of ctx.accounts())
          void call('syncAccount', { params: { accountId: a.id } }).catch(() => undefined);
        void ctx.qc.invalidateQueries({ queryKey: qk.lists });
        void ctx.qc.invalidateQueries({ queryKey: qk.counts });
      },
    },
    {
      id: 'filter_unread',
      label: 'Filter: unread only',
      section: 'Navigate',
      keys: ['shift+u'],
      available: always,
      run: () => toggleFilter('unread'),
    },
    {
      id: 'filter_starred',
      label: 'Filter: starred only',
      section: 'Navigate',
      keys: ['shift+s'],
      available: always,
      run: () => toggleFilter('starred'),
    },
    {
      id: 'filter_attachments',
      label: 'Filter: with attachments',
      section: 'Navigate',
      keys: [],
      available: always,
      run: () => toggleFilter('hasAttachment'),
    },
  ];
  for (const [view, label, keys] of VIEW_KEYS) {
    cmds.push({
      id: `go_${view}`,
      label: `Go to ${label}`,
      section: 'Go to',
      keys: [keys],
      available: always,
      run: () => navigate({ kind: 'view', view }),
    });
  }
  return cmds;
}

/** Native menu items arrive as `shell-command` CustomEvents and run the same handlers. */
export const SHELL_TO_COMMAND: Record<ShellCommand, CommandId> = {
  compose: 'compose',
  search: 'search',
  command_palette: 'palette',
  reply: 'reply',
  reply_all: 'reply_all',
  forward: 'forward',
  done: 'done',
  toggle_read: 'toggle_read',
  undo: 'undo',
  next: 'next',
  previous: 'previous',
  settings: 'settings',
  shortcuts: 'shortcuts',
  toggle_sidebar: 'toggle_sidebar',
  refresh: 'refresh',
};
