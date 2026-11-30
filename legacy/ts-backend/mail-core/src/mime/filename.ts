import { BIDI_CONTROLS, CONTROL_CHARS, INVISIBLE_CHARS, truncateChars } from '../util/text';

export interface SanitizeFilenameOptions {
  /** Used when nothing usable is left. Default `attachment`. */
  fallback?: string;
  /** Maximum length in UTF-8 bytes. Default 200 (below the 255-byte limit of common filesystems). */
  maxBytes?: number;
}

const WINDOWS_RESERVED =
  /^(con|prn|aux|nul|com[0-9\u00b9\u00b2\u00b3]|lpt[0-9\u00b9\u00b2\u00b3]|conin\$|conout\$)$/i;
/** Characters that are path separators or invalid in filenames on common platforms. */
const UNSAFE_CHARS = /[/\\:*?"<>|]/g;

function utf8Length(value: string): number {
  return Buffer.byteLength(value, 'utf8');
}

function truncateUtf8(value: string, maxBytes: number): string {
  if (utf8Length(value) <= maxBytes) return value;
  let out = '';
  let bytes = 0;
  for (const ch of value) {
    const size = utf8Length(ch);
    if (bytes + size > maxBytes) break;
    out += ch;
    bytes += size;
  }
  return out;
}

function clean(value: string): string {
  return value
    .normalize('NFC')
    .replace(CONTROL_CHARS, '')
    .replace(BIDI_CONTROLS, '')
    .replace(INVISIBLE_CHARS, '')
    .replace(UNSAFE_CHARS, '_')
    .replace(/[\s\u00a0]+/g, ' ')
    .replace(/^[\s.]+/, '')
    .replace(/[\s.]+$/, '');
}

/**
 * Makes an untrusted attachment filename safe to display and to offer as a
 * download name. NFC-normalizes, removes control, bidi and invisible
 * characters, replaces path separators and characters invalid on Windows,
 * strips leading dots and trailing dots/spaces, neutralizes Windows reserved
 * device names and caps the length while keeping a short extension. Never
 * returns an empty string.
 */
export function sanitizeFilename(
  name: string | null | undefined,
  options: SanitizeFilenameOptions = {},
): string {
  const maxBytes = Math.max(16, options.maxBytes ?? 200);
  const fallback = clean(options.fallback ?? 'attachment') || 'attachment';
  let value = typeof name === 'string' ? clean(truncateChars(name, 4096)) : '';
  if (value.length === 0) value = fallback;

  const dot = value.lastIndexOf('.');
  let base = dot > 0 ? value.slice(0, dot) : value;
  let ext = dot > 0 ? value.slice(dot) : '';
  if (ext.length > 17 || ext.length < 2) {
    base = value;
    ext = '';
  }
  const stem = base.split('.')[0] ?? base;
  if (WINDOWS_RESERVED.test(stem.trim())) base = `_${base}`;

  const extBytes = utf8Length(ext);
  base = truncateUtf8(base, maxBytes - extBytes).replace(/[\s.]+$/, '');
  if (base.length === 0) base = fallback;
  const result = truncateUtf8(`${base}${ext}`, maxBytes);
  return result.length > 0 ? result : 'attachment';
}

const EXTENSION_BY_TYPE: Record<string, string> = {
  'image/png': '.png',
  'image/jpeg': '.jpg',
  'image/gif': '.gif',
  'image/webp': '.webp',
  'application/pdf': '.pdf',
  'text/plain': '.txt',
  'text/html': '.html',
  'text/calendar': '.ics',
  'message/rfc822': '.eml',
};

/** A neutral fallback name for a part without a filename, e.g. `attachment.pdf`. */
export function fallbackFilename(mimeType: string): string {
  return `attachment${EXTENSION_BY_TYPE[mimeType] ?? ''}`;
}
