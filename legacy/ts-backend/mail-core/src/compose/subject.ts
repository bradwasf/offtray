/**
 * Reply/forward subject prefixes, tolerant of localized variants and
 * counters (`RE[2]:`, `AW:`, `SV:`, `Antw:`, `\u56de\u590d:` ...), without stacking.
 */

const REPLY_WORDS = [
  're',
  'aw',
  'antw',
  'antwort',
  'sv',
  'vs',
  'r',
  'rif',
  'res',
  'odp',
  'ynt',
  'atb',
  'v\u00e1',
  'ref',
  '\u56de\u590d',
  '\u56de\u8986',
  '\u7b54\u590d',
  '\u8fd4\u4fe1',
];
const FORWARD_WORDS = [
  'fwd',
  'fw',
  'wg',
  'tr',
  'rv',
  'enc',
  'vb',
  'doorst',
  'pd',
  'trs',
  'fs',
  'i',
  '\u8f6c\u53d1',
  '\u8f49\u5bc4',
  '\u8ee2\u9001',
];

function prefixPattern(words: string[]): RegExp {
  const alternatives = words
    .map((w) => w.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
    .sort((a, b) => b.length - a.length)
    .join('|');
  return new RegExp(
    `^\\s*(?:${alternatives})\\s*(?:\\[\\d{1,4}\\]|\\(\\d{1,4}\\))?\\s*[:\\uff1a]\\s*`,
    'iu',
  );
}

const REPLY_PREFIX = prefixPattern(REPLY_WORDS);
const FORWARD_PREFIX = prefixPattern(FORWARD_WORDS);

function stripPrefixes(subject: string, pattern: RegExp): string {
  let current = subject.replace(/[\r\n]+/g, ' ').trim();
  for (let i = 0; i < 50; i += 1) {
    const next = current.replace(pattern, '');
    if (next === current) break;
    current = next;
  }
  return current;
}

/** `Re: <subject>` without stacking reply prefixes (localized ones included). */
export function replySubject(subject: string): string {
  return `Re: ${stripPrefixes(subject ?? '', REPLY_PREFIX)}`.trimEnd();
}

/** `Fwd: <subject>` without stacking forward prefixes (localized ones included). */
export function forwardSubject(subject: string): string {
  return `Fwd: ${stripPrefixes(subject ?? '', FORWARD_PREFIX)}`.trimEnd();
}

/** Subject with every leading reply/forward prefix removed (for comparisons and display). */
export function baseSubject(subject: string): string {
  let current = subject ?? '';
  for (let i = 0; i < 50; i += 1) {
    const next = current.replace(REPLY_PREFIX, '').replace(FORWARD_PREFIX, '');
    if (next === current) break;
    current = next;
  }
  return current.trim();
}
