import type {
  AccountId,
  ConversationId,
  DraftContent,
  DraftKind,
  EmailAddress,
  FolderId,
  FolderRuleKind,
  MailboxId,
  MessageId,
  ViewId,
} from '@offtray/contracts';
import { loadLayout, type LayoutPrefs, saveLayout } from '../lib/layoutPrefs';
import { createStore, useStore } from '../lib/store';

/* -------------------------------------------------------------- navigation */

export type Location =
  | { kind: 'view'; view: ViewId; accountId?: AccountId }
  | { kind: 'mailbox'; mailboxId: MailboxId; accountId: AccountId }
  /** An app-only folder (ADR 0025): spans every account. */
  | { kind: 'folder'; folderId: FolderId }
  | { kind: 'search'; q: string; accountId?: AccountId };

export interface Filters {
  unread: boolean;
  starred: boolean;
  hasAttachment: boolean;
}

export interface NavState {
  location: Location;
  /** Location before a search began, restored on Escape. */
  previous: Location | null;
  filters: Filters;
  /** The conversation shown in the reader. */
  openId: ConversationId | null;
  /** The keyboard cursor in the list (aria-activedescendant). */
  activeId: ConversationId | null;
}

export const NO_FILTERS: Filters = { unread: false, starred: false, hasAttachment: false };

export const navStore = createStore<NavState>({
  location: { kind: 'view', view: 'inbox' },
  previous: null,
  filters: NO_FILTERS,
  openId: null,
  activeId: null,
});

export const useNav = <S>(sel: (s: NavState) => S) => useStore(navStore, sel);

export function navigate(location: Location): void {
  navStore.set((s) => ({
    ...s,
    location,
    previous:
      location.kind === 'search' ? (s.location.kind === 'search' ? s.previous : s.location) : null,
    filters: location.kind === 'search' ? NO_FILTERS : s.filters,
    openId: null,
    activeId: null,
  }));
  clearSelection();
}

export function openConversation(id: ConversationId | null): void {
  navStore.set((s) => ({ ...s, openId: id, activeId: id ?? s.activeId }));
}

export function setActive(id: ConversationId | null): void {
  navStore.set((s) => (s.activeId === id ? s : { ...s, activeId: id }));
}

export function toggleFilter(key: keyof Filters): void {
  navStore.set((s) => ({ ...s, filters: { ...s.filters, [key]: !s.filters[key] } }));
  clearSelection();
}

export function sameLocation(a: Location, b: Location): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === 'view' && b.kind === 'view')
    return a.view === b.view && a.accountId === b.accountId;
  if (a.kind === 'mailbox' && b.kind === 'mailbox') return a.mailboxId === b.mailboxId;
  if (a.kind === 'folder' && b.kind === 'folder') return a.folderId === b.folderId;
  if (a.kind === 'search' && b.kind === 'search') return a.q === b.q && a.accountId === b.accountId;
  return false;
}

/* --------------------------------------------------------------- selection */

export interface SelectionState {
  ids: ReadonlySet<ConversationId>;
  anchor: ConversationId | null;
}

export const selectionStore = createStore<SelectionState>({ ids: new Set(), anchor: null });
export const useSelection = <S>(sel: (s: SelectionState) => S) => useStore(selectionStore, sel);

export function clearSelection(): void {
  selectionStore.set((s) => (s.ids.size === 0 && !s.anchor ? s : { ids: new Set(), anchor: null }));
}

export function toggleSelected(id: ConversationId): void {
  selectionStore.set((s) => {
    const ids = new Set(s.ids);
    if (ids.has(id)) ids.delete(id);
    else ids.add(id);
    return { ids, anchor: id };
  });
}

/** Shift-range selection between the anchor and `id` within the ordered `visible` ids. */
export function selectRange(
  id: ConversationId,
  visible: readonly ConversationId[],
  additive = true,
): void {
  selectionStore.set((s) => {
    const anchor = s.anchor ?? navStore.get().activeId ?? id;
    const a = visible.indexOf(anchor);
    const b = visible.indexOf(id);
    if (a < 0 || b < 0) return { ids: new Set([id]), anchor: id };
    const [lo, hi] = a < b ? [a, b] : [b, a];
    const ids = new Set(additive ? s.ids : []);
    for (const v of visible.slice(lo, hi + 1)) ids.add(v);
    return { ids, anchor };
  });
}

export function selectAll(visible: readonly ConversationId[]): void {
  selectionStore.set({ ids: new Set(visible), anchor: visible[0] ?? null });
}

/* ---------------------------------------------------------------- overlays */

export interface ComposeIntent {
  kind: DraftKind;
  accountId?: AccountId;
  inReplyToMessageId?: MessageId;
  /** Open an existing draft instead of creating one. */
  draftId?: string;
  to?: EmailAddress[];
  subject?: string;
  /** Opened from mailto: in mail content. */
  fromMailto?: boolean;
  /** Text kept in memory across a sign-out, applied over the stored draft. */
  restore?: DraftContent;
}

export type SettingsSection =
  | 'appearance'
  | 'behaviour'
  | 'notifications'
  | 'accounts'
  | 'add-account'
  | 'folders'
  | 'security'
  | 'hosting'
  | 'install'
  | 'ai'
  | 'about';

export interface UiState {
  palette: boolean;
  shortcuts: boolean;
  settings: SettingsSection | null;
  compose: (ComposeIntent & { key: number }) | null;
  composeFull: boolean;
  /** Snooze, move (provider folder) or app-only folder picker for the given targets. */
  picker: { type: 'snooze' | 'move' | 'folder'; ids: ConversationId[] } | null;
  /**
   * Create (`folderId: null`) or edit an app-only folder. `fileIds`: conversations
   * to file in the new folder once it exists (from the folder picker).
   */
  folderEdit: { folderId: FolderId | null; fileIds?: ConversationId[]; name?: string } | null;
  /** "Always move mail from …": the routing-rule dialog, prefilled from a message. */
  routeRule: RouteRuleIntent | null;
  /** Settings › Folders opens with this folder's rules expanded. */
  settingsFolderId: FolderId | null;
  /** Settings › Accounts shows the re-authorisation flow for this account. */
  reauthAccountId: AccountId | null;
  searchFocusToken: number;
  /** Narrow layouts: sidebar drawer open. */
  drawer: boolean;
}

/** A routing rule the owner is about to create, prefilled from what they clicked. */
export interface RouteRuleIntent {
  kind: FolderRuleKind;
  /** Lowercased address, domain or topic. */
  value: string;
  /** The account of the message it came from. */
  accountId: AccountId;
  /** The sender as the message showed it (display name is untrusted). */
  sender?: EmailAddress;
  /** Preselected folder (the AI's suggestion, or the folder being viewed). */
  folderId?: FolderId;
}

export const uiStore = createStore<UiState>({
  palette: false,
  shortcuts: false,
  settings: null,
  compose: null,
  composeFull: false,
  picker: null,
  folderEdit: null,
  routeRule: null,
  settingsFolderId: null,
  reauthAccountId: null,
  searchFocusToken: 0,
  drawer: false,
});
export const useUi = <S>(sel: (s: UiState) => S) => useStore(uiStore, sel);

let composeKey = 0;
export function openCompose(intent: ComposeIntent): void {
  composeKey += 1;
  uiStore.set((s) => ({ ...s, compose: { ...intent, key: composeKey }, palette: false }));
}

export function closeCompose(): void {
  uiStore.set((s) => ({ ...s, compose: null, composeFull: false }));
}

export function setUi(patch: Partial<UiState>): void {
  uiStore.set((s) => ({ ...s, ...patch }));
}

export function focusSearch(): void {
  uiStore.set((s) => ({ ...s, searchFocusToken: s.searchFocusToken + 1, palette: false }));
}

/* ------------------------------------------------------------------ layout */

export const layoutStore = createStore<LayoutPrefs>(loadLayout());
export const useLayout = <S>(sel: (s: LayoutPrefs) => S) => useStore(layoutStore, sel);
layoutStore.subscribe(() => saveLayout(layoutStore.get()));

export function toggleSidebar(): void {
  layoutStore.set((s) => ({ ...s, sidebarCollapsed: !s.sidebarCollapsed }));
}

/* ------------------------------------------------------------- list order */

/** Ids currently shown in the conversation list, in display order (for next/previous and ranges). */
export const listOrderStore = createStore<readonly ConversationId[]>([]);
