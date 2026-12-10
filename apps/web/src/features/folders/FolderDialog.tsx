import * as Dialog from '@radix-ui/react-dialog';
import type { ConversationId, Folder } from '@offtray/contracts';
import { ACCOUNT_COLOR_NAMES, AccountDot, Button, Switch, TextField } from '@offtray/ui';
import { type FormEvent, useState } from 'react';
import { errorMessage } from '../../api/client';
import { navigate, navStore, setUi, useUi } from '../../state/app';
import { showToast } from '../../state/toasts';
import { useCommands } from '../commands/CommandsProvider';
import { confirmAction } from '../overlays/Confirm';
import { moveToFolder } from './actions';
import {
  APP_ONLY_NOTE,
  folderErrorText,
  SKIP_INBOX_HELP,
  useCreateFolder,
  useDeleteFolder,
  useFolderMap,
  useUpdateFolder,
} from './api';
import './folders.css';

/** The folder create/edit dialog, opened through `uiStore.folderEdit`. */
export function FolderDialogHost() {
  const edit = useUi((s) => s.folderEdit);
  const folders = useFolderMap();
  const close = () => setUi({ folderEdit: null });
  const folder = edit?.folderId ? folders.get(edit.folderId) : undefined;
  // An edit of a folder that is gone (deleted elsewhere) has nothing to show.
  const open = edit !== null && (edit.folderId === null || folder !== undefined);
  return (
    <Dialog.Root open={open} onOpenChange={(o) => (o ? undefined : close())}>
      <Dialog.Portal>
        <Dialog.Overlay className="dialog-scrim" />
        {open && edit ? (
          <FolderForm
            key={edit.folderId ?? 'new'}
            folder={folder}
            initialName={edit.name}
            fileIds={edit.fileIds}
            onDone={close}
          />
        ) : null}
      </Dialog.Portal>
    </Dialog.Root>
  );
}

/** A row of the eight colours of the design tokens, as a radio group. */
export function ColourChoice({
  value,
  onChange,
  label = 'Colour',
}: {
  value: number;
  onChange: (i: number) => void;
  label?: string;
}) {
  return (
    <div role="radiogroup" aria-label={label} className="folder-colours">
      {ACCOUNT_COLOR_NAMES.map((n, i) => (
        <button
          key={n}
          type="button"
          role="radio"
          aria-checked={value === i}
          aria-label={n}
          title={n}
          className="folder-colours__item"
          onClick={() => onChange(i)}
        >
          <AccountDot colorIndex={i} />
        </button>
      ))}
    </div>
  );
}

function FolderForm({
  folder,
  initialName,
  fileIds,
  onDone,
}: {
  folder: Folder | undefined;
  initialName?: string;
  fileIds?: ConversationId[];
  onDone: () => void;
}) {
  const { ctx } = useCommands();
  const create = useCreateFolder();
  const update = useUpdateFolder();
  const [name, setName] = useState(folder?.name ?? initialName ?? '');
  const [colorIndex, setColorIndex] = useState(folder?.colorIndex ?? 0);
  const [skipInbox, setSkipInbox] = useState(folder?.skipInbox ?? false);
  const [error, setError] = useState<string | null>(null);
  const busy = create.isPending || update.isPending;

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    const trimmed = name.trim();
    if (!trimmed) {
      setError('Give the folder a name.');
      return;
    }
    setError(null);
    try {
      if (folder) {
        await update.mutateAsync({
          folderId: folder.id,
          body: { name: trimmed, colorIndex, skipInbox },
        });
        onDone();
        return;
      }
      const created = await create.mutateAsync({ name: trimmed, colorIndex, skipInbox });
      onDone();
      if (fileIds && fileIds.length > 0) {
        void moveToFolder(ctx, fileIds, created);
      } else {
        showToast({
          message: `Created ${created.name}`,
          action: {
            label: 'Open',
            run: () => navigate({ kind: 'folder', folderId: created.id }),
          },
        });
      }
    } catch (err) {
      setError(folderErrorText(err, 'name'));
    }
  };

  return (
    <Dialog.Content className="dialog folder-dialog" aria-describedby="folder-dialog-note">
      <form className="folder-form" onSubmit={(e) => void submit(e)}>
        <Dialog.Title className="dialog__title">
          {folder ? 'Edit folder' : 'New folder'}
        </Dialog.Title>
        <TextField
          label="Name"
          value={name}
          maxLength={64}
          autoFocus
          error={error ?? undefined}
          onChange={(e) => {
            setName(e.target.value);
            setError(null);
          }}
        />
        <div className="folder-form__row">
          <span className="folder-form__label" aria-hidden="true">
            Colour
          </span>
          <ColourChoice value={colorIndex} onChange={setColorIndex} />
        </div>
        <Switch
          checked={skipInbox}
          onCheckedChange={setSkipInbox}
          label="Hide from Inbox"
          description={SKIP_INBOX_HELP}
        />
        <p id="folder-dialog-note" className="folder-form__note">
          {APP_ONLY_NOTE}
        </p>
        <div className="dialog__actions">
          <Button type="button" variant="ghost" onClick={onDone}>
            Cancel
          </Button>
          <Button type="submit" variant="primary" disabled={busy}>
            {folder ? 'Save' : fileIds?.length ? 'Create and move' : 'Create folder'}
          </Button>
        </div>
      </form>
    </Dialog.Content>
  );
}

/** Asks, then deletes a folder: its conversations return to the Inbox; nothing changes at a provider. */
export function useDeleteFolderFlow() {
  const del = useDeleteFolder();
  return async (folder: Folder) => {
    const n = folder.totalCount;
    const rules = folder.rules.length;
    const ok = await confirmAction({
      title: `Delete “${folder.name}”?`,
      body: [
        n === 0
          ? 'It has no conversations.'
          : `Its ${n === 1 ? 'conversation returns' : `${n.toLocaleString('en-US')} conversations return`} to the Inbox.`,
        rules > 0 ? `Its ${rules === 1 ? 'rule is' : `${rules} rules are`} removed.` : '',
        'No mail is deleted or moved at your provider.',
      ]
        .filter(Boolean)
        .join(' '),
      confirmLabel: 'Delete folder',
      tone: 'danger',
    });
    if (!ok) return false;
    try {
      await del.mutateAsync(folder.id);
    } catch (e) {
      showToast({ tone: 'danger', message: `Couldn’t delete the folder. ${errorMessage(e)}` });
      return false;
    }
    const loc = navStore.get().location;
    if (loc.kind === 'folder' && loc.folderId === folder.id)
      navigate({ kind: 'view', view: 'inbox' });
    showToast({ message: `Deleted ${folder.name}` });
    return true;
  };
}
