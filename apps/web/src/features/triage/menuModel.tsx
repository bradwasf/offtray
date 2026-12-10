import type { ConversationId, Folder, Preferences } from '@offtray/contracts';
import * as ContextMenu from '@radix-ui/react-context-menu';
import * as DropdownMenu from '@radix-ui/react-dropdown-menu';
import { Kbd } from '@offtray/ui';
import { ChevronRight } from 'lucide-react';
import { keyLabel } from '../../lib/keyboard';
import { snoozePresets } from '../../lib/snooze';
import { qk } from '../../api/queries';
import { navStore, setUi } from '../../state/app';
import { canAll, type CommandContext, findSummary, triage } from '../commands/commands';

export interface MenuEntry {
  key: string;
  label: string;
  shortcut?: string;
  /** Small muted note, e.g. "App-only". */
  note?: string;
  danger?: boolean;
  disabled?: boolean;
  run?: () => void;
  children?: MenuEntry[];
  separatorBefore?: boolean;
}

/** The actions offered for a set of conversations, respecting provider capabilities. */
export function conversationMenu(
  ctx: CommandContext,
  ids: ConversationId[],
  prefs: Pick<Preferences, 'timezone' | 'snooze'>,
): MenuEntry[] {
  const summaries = ids.map((id) => findSummary(ctx.qc, id)).filter((s) => s !== undefined);
  const anyUnread = summaries.some((s) => s.unreadCount > 0);
  const allStarred = summaries.length > 0 && summaries.every((s) => s.starred);
  const allPinned = summaries.length > 0 && summaries.every((s) => s.pinned);
  const roles = new Set(summaries.flatMap((s) => s.roles));
  const loc = navStore.get().location;
  const inTrashOrJunkOrDone =
    roles.has('trash') ||
    roles.has('junk') ||
    (loc.kind === 'view' && ['done', 'trash', 'junk'].includes(loc.view));
  const go =
    (
      type: Parameters<typeof triage>[1]['type'],
      extra: Partial<Parameters<typeof triage>[1]> = {},
    ) =>
    () =>
      void triage(ctx, { type, ids, ...extra });
  const presets = snoozePresets(new Date(), prefs);
  const inFolder = summaries.filter((s) => s.folderId);
  const folderNames = new Set(
    inFolder.map(
      (s) => ctx.qc.getQueryData<Folder[]>(qk.folders)?.find((f) => f.id === s.folderId)?.name,
    ),
  );
  const onlyFolder = folderNames.size === 1 ? [...folderNames][0] : undefined;

  const entries: MenuEntry[] = [
    {
      key: 'done',
      label: 'Mark done',
      shortcut: 'e',
      disabled: !canAll(ctx, ids, 'archive'),
      note: canAll(ctx, ids, 'archive') ? undefined : 'No archive',
      run: go('done'),
    },
    ...(inTrashOrJunkOrDone
      ? [
          {
            key: 'restore',
            label: 'Move to Inbox',
            shortcut: 'shift+i',
            run: go(roles.has('junk') ? 'not_spam' : 'restore'),
          },
        ]
      : []),
    {
      key: 'snooze',
      label: 'Snooze',
      note: 'App-only',
      children: [
        ...presets.map((p) => ({
          key: p.id,
          label: p.label,
          note: p.detail,
          run: go('snooze', {
            snoozeUntil: p.at.toISOString(),
            message: `Snoozed until ${p.detail}`,
          }),
        })),
        {
          key: 'custom',
          label: 'Pick date and time…',
          separatorBefore: true,
          run: () => setUi({ picker: { type: 'snooze', ids } }),
        },
        ...(summaries.some((s) => s.snoozedUntil)
          ? [{ key: 'unsnooze', label: 'Unsnooze', run: go('unsnooze') }]
          : []),
      ],
    },
    {
      key: 'move',
      label: 'Move to…',
      shortcut: 'v',
      disabled: !canAll(ctx, ids, 'move'),
      run: () => setUi({ picker: { type: 'move', ids } }),
    },
    {
      key: 'folder',
      label: 'Move to folder…',
      shortcut: 'shift+v',
      note: 'App-only',
      run: () => setUi({ picker: { type: 'folder', ids } }),
    },
    ...(inFolder.length > 0
      ? [
          {
            key: 'unfolder',
            label: onlyFolder ? `Remove from ${onlyFolder}` : 'Remove from folder',
            note: 'App-only',
            run: go('set_folder', {
              ids: inFolder.map((s) => s.id),
              folderId: null,
              message: onlyFolder ? `Removed from ${onlyFolder}` : 'Removed from folder',
            }),
          },
        ]
      : []),
    {
      key: 'read',
      label: anyUnread ? 'Mark read' : 'Mark unread',
      shortcut: 'u',
      separatorBefore: true,
      run: go(anyUnread ? 'mark_read' : 'mark_unread'),
    },
    {
      key: 'star',
      label: allStarred ? 'Unstar' : 'Star',
      shortcut: 's',
      disabled: !canAll(ctx, ids, 'star'),
      run: go(allStarred ? 'unstar' : 'star'),
    },
    {
      key: 'pin',
      label: allPinned ? 'Unpin' : 'Pin',
      shortcut: 'p',
      note: 'App-only',
      run: go(allPinned ? 'unpin' : 'pin'),
    },
    {
      key: 'priority',
      label: 'Priority',
      note: 'App-only',
      children: (['high', 'normal', 'low'] as const).map((p) => ({
        key: p,
        label: p === 'high' ? 'High' : p === 'normal' ? 'Normal' : 'Low',
        run: go('set_priority', { priority: p }),
      })),
    },
    {
      key: 'spam',
      label: 'Move to Junk',
      shortcut: '!',
      separatorBefore: true,
      disabled: !canAll(ctx, ids, 'spam'),
      run: go('spam'),
    },
    {
      key: 'trash',
      label: 'Move to Trash',
      shortcut: '#',
      danger: true,
      disabled: !canAll(ctx, ids, 'trash'),
      run: go('trash'),
    },
  ];
  return entries;
}

function Shortcut({ spec }: { spec?: string }) {
  if (!spec) return null;
  return (
    <span className="menu__shortcut" aria-hidden="true">
      {keyLabel(spec).map((k) => (
        <Kbd key={k}>{k}</Kbd>
      ))}
    </span>
  );
}

function Label({ e }: { e: MenuEntry }) {
  return (
    <>
      <span className="menu__label">{e.label}</span>
      {e.note ? <span className="menu__note">{e.note}</span> : null}
      <Shortcut spec={e.shortcut} />
    </>
  );
}

export function ContextMenuItems({ entries }: { entries: MenuEntry[] }) {
  return (
    <>
      {entries.map((e) => [
        e.separatorBefore ? (
          <ContextMenu.Separator key={`${e.key}-sep`} className="menu__sep" />
        ) : null,
        e.children ? (
          <ContextMenu.Sub key={e.key}>
            <ContextMenu.SubTrigger className="menu__item" disabled={e.disabled}>
              <Label e={e} />
              <ChevronRight className="menu__chevron" aria-hidden="true" />
            </ContextMenu.SubTrigger>
            <ContextMenu.Portal>
              <ContextMenu.SubContent className="menu" sideOffset={4} collisionPadding={8}>
                <ContextMenuItems entries={e.children} />
              </ContextMenu.SubContent>
            </ContextMenu.Portal>
          </ContextMenu.Sub>
        ) : (
          <ContextMenu.Item
            key={e.key}
            className={e.danger ? 'menu__item menu__item--danger' : 'menu__item'}
            disabled={e.disabled}
            onSelect={() => e.run?.()}
          >
            <Label e={e} />
          </ContextMenu.Item>
        ),
      ])}
    </>
  );
}

export function DropdownMenuItems({ entries }: { entries: MenuEntry[] }) {
  return (
    <>
      {entries.map((e) => [
        e.separatorBefore ? (
          <DropdownMenu.Separator key={`${e.key}-sep`} className="menu__sep" />
        ) : null,
        e.children ? (
          <DropdownMenu.Sub key={e.key}>
            <DropdownMenu.SubTrigger className="menu__item" disabled={e.disabled}>
              <Label e={e} />
              <ChevronRight className="menu__chevron" aria-hidden="true" />
            </DropdownMenu.SubTrigger>
            <DropdownMenu.Portal>
              <DropdownMenu.SubContent className="menu" sideOffset={4} collisionPadding={8}>
                <DropdownMenuItems entries={e.children} />
              </DropdownMenu.SubContent>
            </DropdownMenu.Portal>
          </DropdownMenu.Sub>
        ) : (
          <DropdownMenu.Item
            key={e.key}
            className={e.danger ? 'menu__item menu__item--danger' : 'menu__item'}
            disabled={e.disabled}
            onSelect={() => e.run?.()}
          >
            <Label e={e} />
          </DropdownMenu.Item>
        ),
      ])}
    </>
  );
}
