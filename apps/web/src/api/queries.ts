import {
  type AccountId,
  type Account,
  type ConversationId,
  type ConversationPage,
  DEFAULT_PREFERENCES,
  type FolderId,
  type MailboxId,
  type MessageId,
  type Preferences,
  type ServerEvent,
  type ViewId,
} from '@offtray/contracts';
import {
  type InfiniteData,
  QueryClient,
  useInfiniteQuery,
  useMutation,
  useQuery,
  useQueryClient,
} from '@tanstack/react-query';
import { call, isApiError } from './client';

export interface ListSpec {
  view?: ViewId;
  mailboxId?: MailboxId;
  /** An app-only folder (ADR 0025). */
  folderId?: FolderId;
  accountId?: AccountId;
  unread?: boolean;
  starred?: boolean;
  hasAttachment?: boolean;
}

export const qk = {
  session: ['session'] as const,
  preferences: ['preferences'] as const,
  accounts: ['accounts'] as const,
  mailboxes: ['mailboxes'] as const,
  /** App-only folders with their rules (ADR 0025). */
  folders: ['folders'] as const,
  counts: ['counts'] as const,
  lists: ['conversations'] as const,
  list: (spec: ListSpec) => ['conversations', spec] as const,
  searches: ['search'] as const,
  search: (q: string, accountId?: AccountId) => ['search', q, accountId ?? null] as const,
  conversation: (id: ConversationId) => ['conversation', id] as const,
  conversations: ['conversation'] as const,
  body: (id: MessageId, remoteImages: boolean) => ['body', id, remoteImages] as const,
  headers: (id: MessageId) => ['headers', id] as const,
  drafts: ['drafts'] as const,
  draft: (id: string) => ['draft', id] as const,
  outbox: ['outbox'] as const,
  providers: ['providers'] as const,
  devices: ['devices'] as const,
  status: ['status'] as const,
  passkeys: ['passkeys'] as const,
  recovery: ['recovery'] as const,
  host: ['host'] as const,
  meta: ['meta'] as const,
  recipients: (q: string, accountId: string | null) => ['recipients', q, accountId] as const,
};

export function createQueryClient(): QueryClient {
  return new QueryClient({
    defaultOptions: {
      queries: {
        staleTime: 30_000,
        gcTime: 10 * 60_000,
        // The server is usually on loopback: device offline does not mean the server is unreachable.
        networkMode: 'always',
        refetchOnWindowFocus: false,
        retry: (count, err) => {
          if (isApiError(err) && err.status >= 400 && err.status < 500) return false;
          return count < 2;
        },
      },
      mutations: { networkMode: 'always', retry: false },
    },
  });
}

/* --------------------------------------------------------------- queries */

export const useSession = () =>
  useQuery({
    queryKey: qk.session,
    queryFn: () => call('getSession'),
    staleTime: Infinity,
    retry: false,
  });

export const usePreferences = () =>
  useQuery({
    queryKey: qk.preferences,
    queryFn: () => call('getPreferences'),
    staleTime: Infinity,
  });

/** Preferences with the contract defaults while loading. */
export function usePrefs(): Preferences {
  return usePreferences().data ?? DEFAULT_PREFERENCES;
}

export const useAccounts = (enabled = true) =>
  useQuery({
    queryKey: qk.accounts,
    enabled,
    queryFn: async () => (await call('listAccounts')).items,
    staleTime: 60_000,
  });

export function useAccountMap(): Map<string, Account> {
  const { data } = useAccounts();
  return new Map((data ?? []).map((a) => [a.id, a]));
}

export const useMailboxes = () =>
  useQuery({
    queryKey: qk.mailboxes,
    queryFn: async () => (await call('listMailboxes')).items,
    staleTime: 60_000,
  });

export const useCounts = () =>
  useQuery({ queryKey: qk.counts, queryFn: () => call('getViewCounts') });

export const PAGE_SIZE = 50;

export function useConversationList(spec: ListSpec, enabled = true) {
  return useInfiniteQuery({
    queryKey: qk.list(spec),
    enabled,
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      call('listConversations', {
        query: {
          ...spec,
          unread: spec.unread || undefined,
          starred: spec.starred || undefined,
          hasAttachment: spec.hasAttachment || undefined,
          cursor: pageParam ?? undefined,
          limit: PAGE_SIZE,
        },
        signal,
      }),
    getNextPageParam: (last) => last.nextCursor,
  });
}

export function useSearchResults(q: string, accountId?: AccountId) {
  return useInfiniteQuery({
    queryKey: qk.search(q, accountId),
    enabled: q.trim().length > 0,
    initialPageParam: null as string | null,
    queryFn: ({ pageParam, signal }) =>
      call('search', {
        query: { q, accountId, cursor: pageParam ?? undefined, limit: 30 },
        signal,
      }),
    getNextPageParam: (last) => last.nextCursor,
    staleTime: 10_000,
  });
}

export const useConversation = (id: ConversationId | null) =>
  useQuery({
    queryKey: id ? qk.conversation(id) : ['conversation', 'none'],
    enabled: id !== null,
    queryFn: ({ signal }) =>
      call('getConversation', { params: { conversationId: id as ConversationId }, signal }),
  });

export const useMessageBody = (id: MessageId, remoteImages: boolean, enabled = true) =>
  useQuery({
    queryKey: qk.body(id, remoteImages),
    enabled,
    queryFn: ({ signal }) =>
      call('getMessageBody', {
        params: { messageId: id },
        query: remoteImages ? { remoteImages: true } : undefined,
        signal,
      }),
    staleTime: 5 * 60_000,
  });

export const useRawHeaders = (id: MessageId, enabled: boolean) =>
  useQuery({
    queryKey: qk.headers(id),
    enabled,
    queryFn: () => call('getMessageHeaders', { params: { messageId: id } }),
    staleTime: Infinity,
  });

export function useUpdatePreferences() {
  const qc = useQueryClient();
  return useMutation({
    mutationFn: (patch: Partial<Preferences>) => call('updatePreferences', { body: patch }),
    onMutate: async (patch) => {
      await qc.cancelQueries({ queryKey: qk.preferences });
      const prev = qc.getQueryData<Preferences>(qk.preferences);
      if (prev) qc.setQueryData<Preferences>(qk.preferences, { ...prev, ...patch });
      return { prev };
    },
    onError: (_e, _patch, ctx) => {
      if (ctx?.prev) qc.setQueryData(qk.preferences, ctx.prev);
    },
    onSuccess: (data) => qc.setQueryData(qk.preferences, data),
  });
}

/* ------------------------------------------------------ list cache helpers */

export type ListData = InfiniteData<ConversationPage, string | null>;

/** Visits every cached conversation list and search page. */
export function forEachListCache(
  qc: QueryClient,
  fn: (key: readonly unknown[], data: ListData) => ListData | undefined,
): void {
  for (const prefix of [qk.lists, qk.searches]) {
    for (const [key, data] of qc.getQueriesData<ListData>({ queryKey: prefix })) {
      if (!data) continue;
      const next = fn(key, data);
      if (next && next !== data) qc.setQueryData(key, next);
    }
  }
}

/* ---------------------------------------------------- server event routing */

export function applyServerEvent(qc: QueryClient, ev: ServerEvent): void {
  switch (ev.type) {
    case 'hello':
      return;
    case 'sync':
      qc.setQueryData<Account[]>(qk.accounts, (list) =>
        list?.map((a) => (a.id === ev.accountId ? { ...a, sync: ev.sync } : a)),
      );
      return;
    case 'new_mail':
      void qc.invalidateQueries({ queryKey: qk.lists });
      void qc.invalidateQueries({ queryKey: qk.counts });
      void qc.invalidateQueries({ queryKey: qk.mailboxes });
      return;
    case 'outbox':
      // Scheduled sends are counted in the view counts (the Scheduled view).
      void qc.invalidateQueries({ queryKey: qk.outbox });
      void qc.invalidateQueries({ queryKey: qk.counts });
      void qc.invalidateQueries({ queryKey: qk.drafts });
      return;
    case 'session_ended':
      return;
    case 'changed':
      switch (ev.scope) {
        case 'conversations':
          void qc.invalidateQueries({ queryKey: qk.lists });
          void qc.invalidateQueries({ queryKey: qk.searches });
          void qc.invalidateQueries({ queryKey: qk.counts });
          if (ev.conversationIds) {
            for (const id of ev.conversationIds)
              void qc.invalidateQueries({ queryKey: qk.conversation(id) });
          } else {
            void qc.invalidateQueries({ queryKey: qk.conversations });
          }
          return;
        case 'mailboxes':
          void qc.invalidateQueries({ queryKey: qk.mailboxes });
          void qc.invalidateQueries({ queryKey: qk.counts });
          return;
        case 'accounts':
          void qc.invalidateQueries({ queryKey: qk.accounts });
          return;
        case 'drafts':
          void qc.invalidateQueries({ queryKey: qk.drafts });
          void qc.invalidateQueries({ queryKey: qk.counts });
          return;
        case 'outbox':
          void qc.invalidateQueries({ queryKey: qk.outbox });
          void qc.invalidateQueries({ queryKey: qk.counts });
          return;
        case 'folders':
          // Folder changes can file or return conversations (rules, deletion): lists and counts too.
          void qc.invalidateQueries({ queryKey: qk.folders });
          void qc.invalidateQueries({ queryKey: qk.lists });
          void qc.invalidateQueries({ queryKey: qk.searches });
          void qc.invalidateQueries({ queryKey: qk.counts });
          if (ev.conversationIds) {
            for (const id of ev.conversationIds)
              void qc.invalidateQueries({ queryKey: qk.conversation(id) });
          } else {
            void qc.invalidateQueries({ queryKey: qk.conversations });
          }
          return;
        case 'preferences':
          void qc.invalidateQueries({ queryKey: qk.preferences });
          void qc.invalidateQueries({ queryKey: ['ai', 'settings'] });
          return;
      }
  }
}

/** After a reconnect, events may have been missed: refetch everything that is mounted. */
export function resyncAll(qc: QueryClient): void {
  void qc.invalidateQueries({
    predicate: (q) => q.queryKey[0] !== 'session' && q.queryKey[0] !== 'body',
  });
}
