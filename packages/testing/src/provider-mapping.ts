/** Mapping from provider-neutral synthetic placement to the two mailbox models. */
import type { ProviderMessage } from '@offtray/contracts';
import type { Placement, SyntheticMessage } from './types';

/**
 * Labels model: logical mailbox ids the message is a member of. `archive`
 * means "no inbox label", so it contributes nothing.
 */
export function placementToLabels(p: Placement): string[] {
  const out = p.location === 'archive' ? [] : [p.location as string];
  for (const l of p.labels) if (!out.includes(l)) out.push(l);
  return out;
}

/**
 * Folders model: the single logical mailbox id holding the message. Archived
 * mail with user labels is filed into the first label's folder.
 */
export function placementToFolder(p: Placement): string {
  if (p.location === 'archive' && p.labels.length > 0) return p.labels[0] as string;
  return p.location;
}

/** Provider metadata for a synthetic message under provider-chosen keys. */
export function toProviderMessage(
  m: SyntheticMessage,
  opts: { key: string; mailboxKeys: string[]; threadKey: string | null; includeSnippet: boolean },
): ProviderMessage {
  return {
    key: opts.key,
    threadKey: opts.threadKey,
    mailboxKeys: opts.mailboxKeys,
    flags: { ...m.flags },
    receivedAt: m.receivedAt,
    sizeBytes: m.sizeBytes,
    headers: {
      ...m.headers,
      references: [...m.headers.references],
      from: m.headers.from.map((a) => ({ ...a })),
      to: m.headers.to.map((a) => ({ ...a })),
      cc: m.headers.cc.map((a) => ({ ...a })),
      bcc: m.headers.bcc.map((a) => ({ ...a })),
      replyTo: m.headers.replyTo.map((a) => ({ ...a })),
    },
    snippet: opts.includeSnippet ? m.snippet : null,
    hasAttachments: m.hasAttachments,
  };
}
