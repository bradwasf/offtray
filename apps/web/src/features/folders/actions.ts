import type { ConversationId, Folder } from '@offtray/contracts';
import { qk } from '../../api/queries';
import { type CommandContext, findSummary, triage } from '../commands/commands';

/** Files conversations in an app-only folder: optimistic, with Undo. */
export function moveToFolder(
  ctx: CommandContext,
  ids: ConversationId[],
  folder: Pick<Folder, 'id' | 'name' | 'skipInbox'>,
): Promise<void> {
  return triage(ctx, {
    type: 'set_folder',
    ids,
    folderId: folder.id,
    skipInbox: folder.skipInbox,
    message: `Moved to ${folder.name}`,
  });
}

/** Takes conversations out of their folder (they return to the Inbox if they were hidden). */
export function removeFromFolder(ctx: CommandContext, ids: ConversationId[]): Promise<void> {
  const folders = ctx.qc.getQueryData<Folder[]>(qk.folders) ?? [];
  const names = new Set(
    ids
      .map((id) => findSummary(ctx.qc, id)?.folderId)
      .map((fid) => folders.find((f) => f.id === fid)?.name)
      .filter((n): n is string => !!n),
  );
  const only = names.size === 1 ? [...names][0] : undefined;
  return triage(ctx, {
    type: 'set_folder',
    ids,
    folderId: null,
    message: only ? `Removed from ${only}` : 'Removed from folder',
  });
}

/** The targets that are in some folder. */
export function inAnyFolder(ctx: CommandContext, ids: ConversationId[]): ConversationId[] {
  return ids.filter((id) => !!findSummary(ctx.qc, id)?.folderId);
}
