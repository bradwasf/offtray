/**
 * Deterministic JSON layout for the committed fixture packs: stable key order
 * (insertion order of the builders), `\n` line endings, one-space indentation
 * for the two outermost object levels, and every record of an array of
 * objects on a single line (keeps diffs readable and the files small).
 */
import { createHash } from 'node:crypto';

function compact(value: unknown): string {
  const text = JSON.stringify(value);
  if (text === undefined) throw new TypeError('fixture pack contains a non-JSON value');
  return text;
}

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function layout(value: unknown, depth: number): string {
  const pad = ' '.repeat(depth + 1);
  const close = ' '.repeat(depth);
  if (isPlainObject(value) && depth < 2) {
    const entries = Object.entries(value).filter(([, v]) => v !== undefined);
    if (entries.length === 0) return '{}';
    const lines = entries.map(([k, v]) => `${pad}${JSON.stringify(k)}: ${layout(v, depth + 1)}`);
    return `{\n${lines.join(',\n')}\n${close}}`;
  }
  if (Array.isArray(value) && value.length > 0 && value.every(isPlainObject)) {
    const lines = value.map((v) => `${pad}${compact(v)}`);
    return `[\n${lines.join(',\n')}\n${close}]`;
  }
  return compact(value);
}

/** The exact bytes (as text) a pack file holds. Ends with a single `\n`. */
export function formatPack(pack: unknown): string {
  return `${layout(pack, 0)}\n`;
}

export function sha256Hex(text: string): string {
  return createHash('sha256').update(text, 'utf8').digest('hex');
}

/** `SHA256SUMS` content (GNU coreutils format, sorted by file name). */
export function checksumFile(files: ReadonlyMap<string, string>): string {
  return [...files.entries()]
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
    .map(([name, text]) => `${sha256Hex(text)}  ${name}\n`)
    .join('');
}
