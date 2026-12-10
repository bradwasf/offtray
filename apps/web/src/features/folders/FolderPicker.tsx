import * as Dialog from '@radix-ui/react-dialog';
import type { ConversationId, Folder } from '@offtray/contracts';
import { AccountDot, Kbd } from '@offtray/ui';
import { FolderMinus, FolderPlus } from 'lucide-react';
import { type ReactNode, useMemo, useState } from 'react';
import { cx } from '../../lib/cx';
import { setUi } from '../../state/app';
import { findSummary } from '../commands/commands';
import { useCommands } from '../commands/CommandsProvider';
import { fuzzyScore } from '../overlays/CommandPalette';
import { useListKeys } from '../overlays/listKeys';
import { moveToFolder, removeFromFolder } from './actions';
import { byPosition, useFolders } from './api';
import './folders.css';

interface Option {
  key: string;
  label: string;
  icon: ReactNode;
  detail?: string;
  run: () => void;
}

/**
 * "Move to folder…": files the targets in an app-only folder. Folders span
 * every account, so a selection from several accounts is fine.
 */
export function FolderPicker({ ids, onDone }: { ids: ConversationId[]; onDone: () => void }) {
  const { ctx } = useCommands();
  const { data: folders = [], isPending } = useFolders();
  const [query, setQuery] = useState('');
  const current = new Set(ids.map((id) => findSummary(ctx.qc, id)?.folderId ?? null));
  const onlyIn = current.size === 1 ? [...current][0] : undefined;
  const anyInFolder = [...current].some((f) => f !== null);

  const options = useMemo<Option[]>(() => {
    const q = query.trim();
    const pool: Folder[] = byPosition(folders);
    const matched = q
      ? pool
          .map((f) => ({ f, s: fuzzyScore(q, f.name) }))
          .filter((x) => x.s >= 0)
          .sort((a, b) => b.s - a.s)
          .map((x) => x.f)
      : pool;
    const out: Option[] = matched.map((f) => ({
      key: f.id,
      label: f.name,
      icon: <AccountDot colorIndex={f.colorIndex} />,
      detail: f.id === onlyIn ? 'Current' : f.skipInbox ? 'Hidden from Inbox' : undefined,
      run: () => {
        onDone();
        if (f.id !== onlyIn) void moveToFolder(ctx, ids, f);
      },
    }));
    if (anyInFolder && !q) {
      out.push({
        key: 'remove',
        label: 'Remove from folder',
        icon: <FolderMinus />,
        run: () => {
          onDone();
          void removeFromFolder(
            ctx,
            ids.filter((id) => !!findSummary(ctx.qc, id)?.folderId),
          );
        },
      });
    }
    const exact = pool.some((f) => f.name.toLowerCase() === q.toLowerCase());
    if (!exact) {
      out.push({
        key: 'new',
        label: q ? `New folder “${q}”…` : 'New folder…',
        icon: <FolderPlus />,
        run: () => {
          onDone();
          setUi({ folderEdit: { folderId: null, fileIds: ids, name: q || undefined } });
        },
      });
    }
    return out;
  }, [folders, query, onlyIn, anyInFolder, ctx, ids, onDone]);

  const keys = useListKeys(options.length, (i) => options[i]?.run());

  return (
    <Dialog.Content
      className="picker"
      aria-describedby="folder-picker-note"
      onKeyDown={keys.onKeyDown}
    >
      <Dialog.Title className="picker__title">
        Move {ids.length > 1 ? `${ids.length} conversations ` : ''}to folder
      </Dialog.Title>
      <input
        className="ui-input picker__search"
        placeholder="Folder name"
        aria-label="Find a folder"
        autoFocus
        value={query}
        role="combobox"
        aria-expanded="true"
        aria-controls="folder-list"
        aria-activedescendant={options[keys.index] ? `fd-${keys.index}` : undefined}
        onChange={(e) => {
          setQuery(e.target.value);
          keys.setIndex(0);
        }}
      />
      <ul className="picker__list" id="folder-list" role="listbox" aria-label="Folders">
        {isPending ? <li className="picker__empty">Loading folders…</li> : null}
        {options.map((o, i) => (
          <li
            key={o.key}
            id={`fd-${i}`}
            role="option"
            aria-selected={i === keys.index}
            className={cx('picker__item', i === keys.index && 'is-active')}
            onMouseMove={() => keys.setIndex(i)}
            onClick={o.run}
          >
            <span className="picker__icon" aria-hidden="true">
              {o.icon}
            </span>
            <span dir="auto" className="folder-picker__name">
              {o.label}
            </span>
            {o.detail ? <span className="picker__detail">{o.detail}</span> : null}
          </li>
        ))}
      </ul>
      <p id="folder-picker-note" className="picker__note">
        Folders are kept by Offtray; other mail apps don’t see them. <Kbd>↑</Kbd> <Kbd>↓</Kbd>{' '}
        <Kbd>↩</Kbd>
      </p>
    </Dialog.Content>
  );
}
