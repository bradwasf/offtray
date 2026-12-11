/** Mapping from provider-neutral synthetic placement to the two mailbox models. */
import type { Placement } from './types';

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
