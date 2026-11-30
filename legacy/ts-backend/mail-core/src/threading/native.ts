import type { AccountId } from '@shm/contracts';
import { CONTROL_CHARS } from '../util/text';

const MAX_THREAD_KEY = 512;

/**
 * Conversation key for providers with native thread ids (Gmail threadId,
 * Graph conversationId). The provider's key is only unique within one
 * account, so the key is always prefixed with the account id; two accounts
 * reporting the same provider thread id never share a conversation.
 * Returns null for an empty or unusable provider key.
 */
export function nativeThreadKey(
  accountId: AccountId,
  providerThreadKey: string | null | undefined,
): string | null {
  if (typeof providerThreadKey !== 'string') return null;
  const key = providerThreadKey.trim();
  if (key.length === 0 || key.length > MAX_THREAD_KEY) return null;
  CONTROL_CHARS.lastIndex = 0;
  if (CONTROL_CHARS.test(key)) {
    CONTROL_CHARS.lastIndex = 0;
    return null;
  }
  CONTROL_CHARS.lastIndex = 0;
  return `${accountId}:native:${encodeURIComponent(key)}`;
}

/** Inverse check: true when `threadKey` was produced for `accountId`. */
export function threadKeyBelongsTo(accountId: AccountId, threadKey: string): boolean {
  return threadKey.startsWith(`${accountId}:native:`);
}
