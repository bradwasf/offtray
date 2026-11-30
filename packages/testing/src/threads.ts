/**
 * Header-based conversation grouping for generated data (not the engine's
 * threading algorithm). Union-find over Message-ID, In-Reply-To and
 * References; robust to loops, duplicates and missing ids.
 */
import { stableHash } from './random';
import type { HeaderMetadata } from './types';

export function assignThreadIds(
  messages: ReadonlyArray<{ id: string; headers: HeaderMetadata }>,
): Map<string, string> {
  const parent = new Map<string, string>();
  const find = (x: string): string => {
    let root = x;
    while (parent.get(root) !== undefined && parent.get(root) !== root)
      root = parent.get(root) as string;
    let cur = x;
    while (cur !== root) {
      const next = parent.get(cur) as string;
      parent.set(cur, root);
      cur = next;
    }
    return root;
  };
  const union = (a: string, b: string) => {
    if (!parent.has(a)) parent.set(a, a);
    if (!parent.has(b)) parent.set(b, b);
    const ra = find(a);
    const rb = find(b);
    if (ra !== rb) parent.set(ra < rb ? rb : ra, ra < rb ? ra : rb);
  };
  for (const m of messages) {
    const self = `msg:${m.id}`;
    if (!parent.has(self)) parent.set(self, self);
    const ids = [m.headers.messageId, m.headers.inReplyTo, ...m.headers.references].filter(
      (v): v is string => typeof v === 'string' && v.length > 0,
    );
    for (const id of ids) union(self, `mid:${id}`);
  }
  const out = new Map<string, string>();
  for (const m of messages) out.set(m.id, `thread-${stableHash(find(`msg:${m.id}`), 12)}`);
  return out;
}
