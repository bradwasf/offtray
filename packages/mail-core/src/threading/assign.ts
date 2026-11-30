/**
 * Header-based conversation assignment for providers without native threads.
 *
 * A conservative, lookup-driven variant of JWZ threading: a message belongs
 * to the conversation(s) that already hold any message whose Message-ID, or
 * whose References/In-Reply-To, mention one of this message's ids. Subjects
 * are never used. Every lookup is scoped to one account.
 */
import type { AccountId, ConversationId } from '@shm/contracts';
import { boundReferences, normalizeMessageId, parseMessageIdList } from '../mime/message-id';

/**
 * Storage port. Must return the ids of conversations OF THIS ACCOUNT ONLY that
 * have any of `ids` indexed as a thread key (see `ThreadDecision.threadKeys`).
 */
export interface ThreadLookupPort {
  findConversationsByMessageIds(
    accountId: AccountId,
    ids: readonly string[],
  ): Promise<readonly ConversationId[]> | readonly ConversationId[];
}

export interface ThreadingInput {
  accountId: AccountId;
  /** Raw or normalized header values; they are normalized again here. */
  messageId: string | null;
  inReplyTo: string | null;
  references: readonly string[];
  /**
   * Set by the caller when a DIFFERENT message of this account (not a copy of
   * this one in another folder) already uses this Message-ID. The id is then
   * treated as unusable: it is neither looked up nor indexed, so a reused or
   * forged Message-ID cannot pull this message into, or merge, unrelated
   * conversations.
   */
  messageIdCollision?: boolean;
}

export interface ThreadingOptions {
  /** References considered (root + most recent ancestors). Default 50. */
  maxReferences?: number;
  /**
   * Upper bound on conversations merged by one message. A message that would
   * merge more is treated as suspicious (a "hub" id shared by unrelated mail);
   * it then joins only the conversation of its direct parent, or starts a new
   * one. Default 8.
   */
  maxMerge?: number;
}

export type ThreadDecision =
  | { action: 'create'; threadKeys: string[] }
  | { action: 'join'; conversationId: ConversationId; threadKeys: string[] }
  | {
      action: 'merge';
      /** Surviving conversation (the lexicographically smallest id: deterministic, oldest ULID). */
      conversationId: ConversationId;
      /** Conversations to fold into `conversationId`. */
      merge: ConversationId[];
      threadKeys: string[];
    };

export interface ThreadingResult {
  decision: ThreadDecision;
  /** Non-fatal observations for diagnostics (never contain ids or content). */
  warnings: Array<
    | 'no_message_id'
    | 'message_id_collision'
    | 'self_reference'
    | 'merge_limit'
    | 'references_truncated'
  >;
}

function uniqueSorted(ids: readonly ConversationId[]): ConversationId[] {
  return [...new Set(ids)].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
}

/**
 * Decides whether a message joins an existing conversation, starts a new one
 * or merges several. `threadKeys` are the normalized ids the caller must index
 * for this message's conversation (its own Message-ID unless it collided, plus
 * its In-Reply-To and bounded References), so later relatives find it even
 * when they arrive out of order.
 */
export async function assignConversation(
  input: ThreadingInput,
  port: ThreadLookupPort,
  options: ThreadingOptions = {},
): Promise<ThreadingResult> {
  const maxReferences = Math.max(1, options.maxReferences ?? 50);
  const maxMerge = Math.max(2, options.maxMerge ?? 8);
  const warnings: ThreadingResult['warnings'] = [];

  const ownId = normalizeMessageId(input.messageId);
  if (!ownId) warnings.push('no_message_id');
  const usableOwnId = ownId && !input.messageIdCollision ? ownId : null;
  if (ownId && input.messageIdCollision) warnings.push('message_id_collision');

  // Bound the work on hostile, enormous References before parsing them.
  const window = maxReferences * 4;
  const refInput =
    input.references.length > window
      ? [input.references[0]!, ...input.references.slice(-window)]
      : input.references;
  const allRefs = refInput.flatMap((r) => parseMessageIdList(r));
  const refsNoSelf = allRefs.filter((id) => id !== ownId);
  const parent = normalizeMessageId(input.inReplyTo);
  if (allRefs.length !== refsNoSelf.length || (parent !== null && parent === ownId)) {
    warnings.push('self_reference');
  }
  const directParent = parent !== null && parent !== ownId ? parent : (refsNoSelf.at(-1) ?? null);
  const dedupedRefs = [...new Set(refsNoSelf)];
  if (dedupedRefs.length > maxReferences) warnings.push('references_truncated');
  const refs = boundReferences(dedupedRefs, maxReferences);

  const keys: string[] = [];
  const add = (id: string | null): void => {
    if (id && !keys.includes(id)) keys.push(id);
  };
  add(usableOwnId);
  add(directParent);
  for (const id of refs) add(id);

  if (keys.length === 0) return { decision: { action: 'create', threadKeys: [] }, warnings };

  const found = uniqueSorted(await port.findConversationsByMessageIds(input.accountId, keys));
  if (found.length === 0) return { decision: { action: 'create', threadKeys: keys }, warnings };
  if (found.length === 1) {
    return { decision: { action: 'join', conversationId: found[0]!, threadKeys: keys }, warnings };
  }
  if (found.length <= maxMerge) {
    const [target, ...rest] = found;
    return {
      decision: { action: 'merge', conversationId: target!, merge: rest, threadKeys: keys },
      warnings,
    };
  }

  warnings.push('merge_limit');
  if (directParent) {
    const parentHits = uniqueSorted(
      await port.findConversationsByMessageIds(input.accountId, [directParent]),
    );
    if (parentHits.length === 1) {
      return {
        decision: {
          action: 'join',
          conversationId: parentHits[0]!,
          threadKeys: [usableOwnId, directParent].filter((k): k is string => k !== null),
        },
        warnings,
      };
    }
  }
  return { decision: { action: 'create', threadKeys: usableOwnId ? [usableOwnId] : [] }, warnings };
}
