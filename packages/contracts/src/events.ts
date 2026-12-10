import { z } from 'zod';
import { OutboxItem, SyncState } from './domain';
import { AccountId, ConversationId } from './ids';

/**
 * Server-sent events on GET /api/v1/events. Events are hints to refetch: they
 * never carry mail content, so a missed event cannot desynchronize a client.
 */
export const ServerEvent = z.discriminatedUnion('type', [
  z.object({ type: z.literal('hello'), serverVersion: z.string(), apiVersion: z.string() }),
  z.object({ type: z.literal('sync'), accountId: AccountId, sync: SyncState }),
  z.object({
    type: z.literal('changed'),
    scope: z.enum([
      'conversations',
      'mailboxes',
      'accounts',
      'drafts',
      'outbox',
      'preferences',
      'folders',
    ]),
    accountId: AccountId.nullable(),
    /** Affected conversations when the set is small; null means "refetch the lists". */
    conversationIds: z.array(ConversationId).nullable(),
  }),
  z.object({
    type: z.literal('new_mail'),
    accountId: AccountId,
    count: z.number().int().positive(),
  }),
  z.object({ type: z.literal('outbox'), item: OutboxItem }),
  /** The session was revoked or expired; the client must stop and re-authenticate. */
  z.object({ type: z.literal('session_ended') }),
]);
export type ServerEvent = z.infer<typeof ServerEvent>;
