import * as DropdownMenu from '@radix-ui/react-dropdown-menu';
import type { FolderId } from '@offtray/contracts';
import { IconButton } from '@offtray/ui';
import { FolderCog } from 'lucide-react';
import { useEffect } from 'react';
import { navigate, setUi } from '../../state/app';
import { useFolders } from './api';
import { useDeleteFolderFlow } from './FolderDialog';

/** The folder view's options: edit, manage rules, delete. */
export function FolderHeaderMenu({ folderId }: { folderId: FolderId }) {
  const { data: folders, isSuccess } = useFolders();
  const folder = folders?.find((f) => f.id === folderId);
  const deleteFolder = useDeleteFolderFlow();

  // Deleted on another device: there is nothing left to show here.
  useEffect(() => {
    if (isSuccess && !folder) navigate({ kind: 'view', view: 'inbox' });
  }, [isSuccess, folder]);

  if (!folder) return null;
  return (
    <DropdownMenu.Root>
      <DropdownMenu.Trigger asChild>
        <IconButton label="Folder options">
          <FolderCog />
        </IconButton>
      </DropdownMenu.Trigger>
      <DropdownMenu.Portal>
        <DropdownMenu.Content className="menu" align="end" sideOffset={6} collisionPadding={8}>
          <DropdownMenu.Item
            className="menu__item"
            onSelect={() => setUi({ folderEdit: { folderId: folder.id } })}
          >
            <span className="menu__label">Edit folder…</span>
          </DropdownMenu.Item>
          <DropdownMenu.Item
            className="menu__item"
            onSelect={() => setUi({ settings: 'folders', settingsFolderId: folder.id })}
          >
            <span className="menu__label">Manage rules…</span>
            <span className="menu__note">
              {folder.rules.length === 0
                ? 'None yet'
                : `${folder.rules.length} ${folder.rules.length === 1 ? 'rule' : 'rules'}`}
            </span>
          </DropdownMenu.Item>
          <DropdownMenu.Separator className="menu__sep" />
          <DropdownMenu.Item
            className="menu__item menu__item--danger"
            onSelect={() => void deleteFolder(folder)}
          >
            <span className="menu__label">Delete folder…</span>
          </DropdownMenu.Item>
        </DropdownMenu.Content>
      </DropdownMenu.Portal>
    </DropdownMenu.Root>
  );
}
