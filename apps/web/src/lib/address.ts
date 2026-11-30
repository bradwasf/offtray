import type { EmailAddress } from '@offtray/contracts';

/**
 * Pragmatic address check for the composer: one @, no whitespace or
 * structural characters, a dotted domain (or a reserved single-label test
 * domain is rejected). Unicode local parts and IDN domains are allowed.
 */
const ADDRESS_RE = /^[^\s@<>()[\]",;:\\]+@[^\s@<>()[\]",;:\\]+\.[^\s@<>()[\]",;:\\.]{2,}$/u;

export function isValidAddress(address: string): boolean {
  return address.length <= 320 && ADDRESS_RE.test(address);
}

/** Parses `Name <a@b>`, `"Last, First" <a@b>` or `a@b`. */
export function parseOne(raw: string): EmailAddress | null {
  const text = raw.trim();
  if (!text) return null;
  const angle = /^(.*)<([^<>]+)>\s*$/u.exec(text);
  if (angle) {
    const name = (angle[1] ?? '')
      .trim()
      .replace(/^"(.*)"$/u, '$1')
      .trim();
    return { name: name || null, address: (angle[2] ?? '').trim() };
  }
  return { name: null, address: text.replace(/^mailto:/i, '') };
}

/** Splits pasted or typed text into addresses on commas, semicolons and newlines outside quotes. */
export function parseRecipients(text: string): EmailAddress[] {
  const out: EmailAddress[] = [];
  let buf = '';
  let quoted = false;
  let angle = false;
  for (const ch of text) {
    if (ch === '"') quoted = !quoted;
    if (ch === '<') angle = true;
    if (ch === '>') angle = false;
    if (!quoted && !angle && (ch === ',' || ch === ';' || ch === '\n')) {
      const a = parseOne(buf);
      if (a) out.push(a);
      buf = '';
    } else {
      buf += ch;
    }
  }
  const last = parseOne(buf);
  if (last) out.push(last);
  return out;
}

export function formatAddress(a: EmailAddress): string {
  return a.name ? `${a.name} <${a.address}>` : a.address;
}

const HONORIFICS = /^(dr|mr|mrs|ms|mx|prof|sir|dame)\.?$/i;

/** Short display label for a participant: first name, or the local part when there is no name. */
export function shortName(a: EmailAddress): string {
  if (a.name?.trim()) {
    const n = a.name.trim();
    const words = n.split(/\s+/u).filter((w) => !HONORIFICS.test(w));
    return words[0] ?? n;
  }
  return a.address.split('@')[0] ?? a.address;
}

export function displayName(a: EmailAddress): string {
  return a.name?.trim() || a.address;
}
