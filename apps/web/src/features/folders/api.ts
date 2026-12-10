/**
 * App-only folders and routing rules (ADR 0025): queries, mutations and the
 * small pieces of wording shared by the sidebar, pickers, reader and
 * Settings. Folders live in Offtray's store; nothing here writes to a
 * provider.
 */
import type {
  AccountId,
  CreateFolderRequest,
  CreateFolderRuleRequest,
  Folder,
  FolderId,
  FolderRule,
  FolderRuleId,
  FolderRuleKind,
  Topic,
  UpdateFolderRequest,
} from '@offtray/contracts';
import { useMutation, useQuery, useQueryClient } from '@tanstack/react-query';
import { call, isApiError } from '../../api/client';
import { qk } from '../../api/queries';

export const useFolders = (enabled = true) =>
  useQuery({
    queryKey: qk.folders,
    enabled,
    queryFn: async () => (await call('listFolders')).items,
    staleTime: 60_000,
  });

/** Folders by id, from the cached list. */
export function useFolderMap(): Map<string, Folder> {
  const { data } = useFolders();
  return new Map((data ?? []).map((f) => [f.id, f]));
}

/** Sorted by position (the server already sends them so; this keeps optimistic edits honest). */
export const byPosition = (folders: readonly Folder[]): Folder[] =>
  [...folders].sort((a, b) => a.position - b.position);

function useInvalidateFolders() {
  const qc = useQueryClient();
  return () => {
    void qc.invalidateQueries({ queryKey: qk.folders });
    void qc.invalidateQueries({ queryKey: qk.counts });
  };
}

export function useCreateFolder() {
  const qc = useQueryClient();
  const invalidate = useInvalidateFolders();
  return useMutation({
    mutationFn: (body: CreateFolderRequest) => call('createFolder', { body }),
    onSuccess: (folder) => {
      qc.setQueryData<Folder[]>(qk.folders, (list) =>
        list ? byPosition([...list.filter((f) => f.id !== folder.id), folder]) : list,
      );
      invalidate();
    },
  });
}

export function useUpdateFolder() {
  const qc = useQueryClient();
  const invalidate = useInvalidateFolders();
  return useMutation({
    mutationFn: ({ folderId, body }: { folderId: FolderId; body: UpdateFolderRequest }) =>
      call('updateFolder', { params: { folderId }, body }),
    onSuccess: (folder, { body }) => {
      // A position change renumbers the others: refetch rather than guess.
      if (body.position === undefined)
        qc.setQueryData<Folder[]>(qk.folders, (list) =>
          list?.map((f) => (f.id === folder.id ? folder : f)),
        );
      invalidate();
      // skipInbox changes which views list the folder's conversations.
      if (body.skipInbox !== undefined) {
        void qc.invalidateQueries({ queryKey: qk.lists });
        void qc.invalidateQueries({ queryKey: qk.searches });
      }
    },
  });
}

export function useDeleteFolder() {
  const qc = useQueryClient();
  const invalidate = useInvalidateFolders();
  return useMutation({
    mutationFn: (folderId: FolderId) => call('deleteFolder', { params: { folderId } }),
    onSuccess: (_r, folderId) => {
      qc.setQueryData<Folder[]>(qk.folders, (list) => list?.filter((f) => f.id !== folderId));
      invalidate();
      // Its conversations return to the Inbox.
      void qc.invalidateQueries({ queryKey: qk.lists });
      void qc.invalidateQueries({ queryKey: qk.searches });
      void qc.invalidateQueries({ queryKey: qk.conversations });
    },
  });
}

export function useCreateFolderRule() {
  const qc = useQueryClient();
  const invalidate = useInvalidateFolders();
  return useMutation({
    mutationFn: ({ folderId, body }: { folderId: FolderId; body: CreateFolderRuleRequest }) =>
      call('createFolderRule', { params: { folderId }, body }),
    onSuccess: (result) => {
      invalidate();
      if (result.filedConversations > 0) {
        void qc.invalidateQueries({ queryKey: qk.lists });
        void qc.invalidateQueries({ queryKey: qk.searches });
        void qc.invalidateQueries({ queryKey: qk.conversations });
      }
    },
  });
}

export function useDeleteFolderRule() {
  const invalidate = useInvalidateFolders();
  return useMutation({
    mutationFn: ({ folderId, ruleId }: { folderId: FolderId; ruleId: FolderRuleId }) =>
      call('deleteFolderRule', { params: { folderId, ruleId } }),
    onSuccess: invalidate,
  });
}

/* ----------------------------------------------------------------- wording */

export const TOPIC_LABEL: Record<Topic, string> = {
  newsletter: 'Newsletter',
  notification: 'Notification',
  mailing_list: 'Mailing list',
};

/** "newsletters", for "Move all newsletters to…". */
export const TOPIC_PLURAL: Record<Topic, string> = {
  newsletter: 'newsletters',
  notification: 'notifications',
  mailing_list: 'mailing lists',
};

export const RULE_KIND_LABEL: Record<FolderRuleKind, string> = {
  sender: 'Sender',
  domain: 'Domain',
  topic: 'Topic',
};

export const isTopic = (v: string): v is Topic =>
  v === 'newsletter' || v === 'notification' || v === 'mailing_list';

/** "From maya@example.org", "From anyone at example.org", "Newsletters". */
export function ruleText(rule: Pick<FolderRule, 'kind' | 'value'>): string {
  if (rule.kind === 'sender') return `From ${rule.value}`;
  if (rule.kind === 'domain') return `From anyone at ${rule.value}`;
  return isTopic(rule.value) ? `All ${TOPIC_PLURAL[rule.value]}` : rule.value;
}

/** The lowercased domain of an address ("" when it has none). */
export function domainOf(address: string): string {
  const at = address.lastIndexOf('@');
  return at < 0 ? '' : address.slice(at + 1).toLowerCase();
}

export const accountText = (
  accountId: AccountId | null,
  accounts: ReadonlyMap<string, { displayName: string }>,
): string =>
  accountId === null
    ? 'All accounts'
    : (accounts.get(accountId)?.displayName ?? 'An account no longer on this server');

/** The server's message for one field of a `validation_failed`, or a `conflict`. */
export function fieldError(e: unknown, field: string): string | null {
  if (isApiError(e, 'validation_failed')) {
    const d = e.details.find((x) => x.path === field || x.path.endsWith(`.${field}`));
    return d ? d.message : null;
  }
  return null;
}

/** Display text for a failed folder request: conflicts and invalid values in plain words. */
export function folderErrorText(e: unknown, field = 'name'): string {
  if (isApiError(e, 'conflict')) return e.message || 'That conflicts with an existing folder.';
  const f = fieldError(e, field);
  if (f) return f;
  if (isApiError(e)) return e.message || 'Something went wrong.';
  return 'Something went wrong.';
}

export const SKIP_INBOX_HELP =
  'Hide from Inbox — mail stays in your provider’s inbox; only Offtray’s views change.';

export const APP_ONLY_NOTE =
  'Folders and their rules are kept by Offtray on this server. Other mail apps don’t see them, and nothing moves at your provider.';
