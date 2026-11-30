/** Small string helpers shared by every module. Pure, no I/O. */

/* eslint-disable no-control-regex, no-misleading-character-class -- these patterns exist to
   find control, bidi and invisible characters in hostile input; listing them is the point. */

/** C0 controls, DEL and C1 controls. */
export const CONTROL_CHARS = /[\u0000-\u001f\u007f-\u009f]/g;

/** C0/C1 controls except TAB, LF and CR (for multi-line text). */
export const CONTROL_CHARS_EXCEPT_WHITESPACE =
  /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]/g;

/**
 * Bidirectional embedding, override and isolate controls plus the implicit
 * marks. They let a sender visually reorder a filename or display name
 * (`invoice\u202efdp.exe` renders as `invoiceexe.pdf`).
 */
export const BIDI_CONTROLS = /[\u061c\u200e\u200f\u202a-\u202e\u2066-\u2069]/g;

/**
 * Invisible characters used for preheader padding and filename spoofing.
 * ZWJ (U+200D) is kept: emoji sequences and several scripts need it.
 */
export const INVISIBLE_CHARS =
  /[\u00ad\u034f\u061c\u115f\u1160\u17b4\u17b5\u180e\u200b\u200c\u200e\u200f\u202a-\u202e\u2060-\u206f\u3164\ufeff\uffa0]/g;

/** CR, LF and NUL: the characters that allow header injection. */
export const HEADER_INJECTION_CHARS = /[\r\n\u0000]/;

/** Internal soft/hard break markers used by `htmlToText`. */
export const BREAK_RUN = /[\u0001\u0002\n](?:[ \t]*[\u0001\u0002\n])*/g;

/* eslint-enable no-control-regex, no-misleading-character-class */

export function hasControlChars(value: string): boolean {
  CONTROL_CHARS.lastIndex = 0;
  const found = CONTROL_CHARS.test(value);
  CONTROL_CHARS.lastIndex = 0;
  return found;
}

/** Truncates to at most `max` UTF-16 code units without splitting a surrogate pair. */
export function truncateChars(value: string, max: number): string {
  if (value.length <= max) return value;
  let end = Math.max(0, max);
  const code = value.charCodeAt(end - 1);
  if (end > 0 && code >= 0xd800 && code <= 0xdbff) end -= 1;
  return value.slice(0, end);
}

/** Truncates to at most `max` user-perceived characters (grapheme clusters). */
export function truncateGraphemes(value: string, max: number): string {
  if (value.length <= max) return value;
  const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });
  let out = '';
  let count = 0;
  for (const { segment } of segmenter.segment(value)) {
    if (count >= max) break;
    out += segment;
    count += 1;
  }
  return out;
}

export function utf8ByteLength(value: string): number {
  return Buffer.byteLength(value, 'utf8');
}

/** Minimal HTML escaping for text and double-quoted attribute values. */
export function escapeHtml(value: string): string {
  return value
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

/** Collapses all whitespace runs (including NBSP) to single spaces and trims. */
export function collapseWhitespace(value: string): string {
  return value.replace(/[\s\u00a0]+/g, ' ').trim();
}

/** Display-name cleanup: no controls, no bidi tricks, single spaces, bounded. */
export function cleanDisplayText(value: string, max: number): string {
  return truncateChars(
    collapseWhitespace(value.replace(CONTROL_CHARS, ' ').replace(BIDI_CONTROLS, '')),
    max,
  );
}
