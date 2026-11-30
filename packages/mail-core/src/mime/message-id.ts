/**
 * RFC 5322 msg-id handling. Header values are hostile: they may be absent,
 * duplicated, unbracketed, enormous or garbage.
 */

/** Maximum length of one normalized msg-id including the angle brackets. */
export const MAX_MESSAGE_ID_LENGTH = 250;

/** Printable ASCII without space, angle brackets or other separators that never belong in an id. */
const ID_LEFT = /^[!#-'*+\-/-9=?A-Z^-~.]+$/;
const ID_RIGHT = /^[!#-'*+\-/-9=?A-Z^-~.[\]]+$/;

/** Placeholder values some broken mailers emit for every message. */
const JUNK_LEFT = new Set(['', '0', '1', 'null', 'undefined', 'none', 'unknown', 'nil']);

function validInner(inner: string): string | null {
  if (inner.length < 3 || inner.length > MAX_MESSAGE_ID_LENGTH - 2) return null;
  const at = inner.lastIndexOf('@');
  if (at <= 0 || at === inner.length - 1) return null;
  const left = inner.slice(0, at);
  const right = inner.slice(at + 1);
  if (!ID_LEFT.test(left) || !ID_RIGHT.test(right)) return null;
  if (JUNK_LEFT.has(left.toLowerCase())) return null;
  return `<${inner}>`;
}

/**
 * Returns the first valid msg-id in `value` in canonical `<left@right>` form,
 * or null. Accepts a bare `left@right` without brackets (seen from broken
 * mailers). Case is preserved: msg-ids compare case-sensitively.
 */
export function normalizeMessageId(value: string | null | undefined): string | null {
  if (typeof value !== 'string') return null;
  const bounded = value.length > 4096 ? value.slice(0, 4096) : value;
  const bracketed = /<([^<>\s]{1,1024})>/.exec(bounded);
  if (bracketed) return validInner(bracketed[1]!);
  const bare = bounded.trim();
  if (/\s/.test(bare)) return null;
  return validInner(bare);
}

/**
 * Extracts every valid msg-id from a References / In-Reply-To value, in order,
 * de-duplicated. Scanning is bounded by `maxScan` characters (head and tail
 * of an oversized value, so the root and the closest ancestors survive).
 */
export function parseMessageIdList(value: string | null | undefined, maxScan = 65_536): string[] {
  if (typeof value !== 'string' || value.length === 0) return [];
  // Keep the head (thread root) and the tail (closest ancestors) of huge values.
  const head = Math.min(4096, Math.floor(maxScan / 4));
  const bounded =
    value.length > maxScan
      ? `${value.slice(0, head)} ${value.slice(value.length - (maxScan - head))}`
      : value;
  const out: string[] = [];
  const seen = new Set<string>();
  const re = /<([^<>\s]{1,1024})>/g;
  let match: RegExpExecArray | null;
  while ((match = re.exec(bounded)) !== null) {
    const id = validInner(match[1]!);
    if (id && !seen.has(id)) {
      seen.add(id);
      out.push(id);
    }
  }
  if (out.length === 0) {
    // Some mailers send unbracketed, whitespace-separated ids.
    for (const token of bounded.split(/[\s,]+/)) {
      const id = validInner(token);
      if (id && !seen.has(id)) {
        seen.add(id);
        out.push(id);
      }
    }
  }
  return out;
}

/**
 * Bounds a References list: keeps the first id (thread root) and the most
 * recent `max - 1` ids (closest ancestors), which is what threading needs.
 */
export function boundReferences(ids: readonly string[], max: number): string[] {
  if (ids.length <= max) return [...ids];
  if (max <= 0) return [];
  if (max === 1) return [ids[ids.length - 1]!];
  return [ids[0]!, ...ids.slice(ids.length - (max - 1))];
}
