/**
 * Search query parsing into a structured, storage-neutral filter. This module
 * never builds SQL or FTS syntax; the storage package does that from the
 * filter. It never throws: unusable parts become warnings.
 */
import { CONTROL_CHARS } from '../util/text';
import { isValidTimeZone, localToInstant, parseIsoDate } from '../time/zoned';

export interface SearchFilter {
  text: string[]; // free-text terms and quoted phrases (AND)
  from: string[];
  to: string[];
  subject: string[];
  hasAttachment: boolean | null;
  unread: boolean | null;
  starred: boolean | null;
  placement: 'inbox' | 'archive' | 'sent' | 'drafts' | 'trash' | 'junk' | null;
  after: number | null; // epoch ms, inclusive: start of the given local day
  before: number | null; // epoch ms, exclusive: start of the given local day
}

export interface InterpretedQuery {
  text: string;
  filters: Array<{ key: string; value: string }>;
  warnings: string[];
}

export interface ParsedSearchQuery {
  filter: SearchFilter;
  interpreted: InterpretedQuery;
}

export interface SearchParseOptions {
  /** IANA timezone used for `after:`/`before:` dates. Invalid values fall back to UTC with a warning. */
  timezone?: string;
  /** Characters considered; the rest is ignored with a warning. Default 512 (the API limit). */
  maxLength?: number;
  /** Terms considered; extra terms are ignored with a warning. Default 32. */
  maxTerms?: number;
  /** Maximum length of a single term or filter value. Default 128. */
  maxTermLength?: number;
}

const PLACEMENTS: Record<string, SearchFilter['placement']> = {
  inbox: 'inbox',
  archive: 'archive',
  done: 'archive',
  sent: 'sent',
  drafts: 'drafts',
  trash: 'trash',
  junk: 'junk',
  spam: 'junk',
};

const KNOWN_KEYS = new Set(['from', 'to', 'subject', 'has', 'is', 'in', 'after', 'before']);

interface Token {
  key: string | null;
  value: string;
  quoted: boolean;
  /** For warnings: the term as typed (bounded). */
  raw: string;
}

function emptyFilter(): SearchFilter {
  return {
    text: [],
    from: [],
    to: [],
    subject: [],
    hasAttachment: null,
    unread: null,
    starred: null,
    placement: null,
    after: null,
    before: null,
  };
}

function shortForWarning(value: string): string {
  return value.length > 40 ? `${value.slice(0, 40)}...` : value;
}

function tokenize(q: string, warnings: string[]): Token[] {
  const tokens: Token[] = [];
  let i = 0;
  const n = q.length;
  const isSpace = (c: string | undefined): boolean => c !== undefined && /\s/.test(c);
  const readQuoted = (): { value: string; closed: boolean } => {
    // q[i] is the opening quote
    i += 1;
    const start = i;
    while (i < n && q[i] !== '"') i += 1;
    const value = q.slice(start, i);
    const closed = i < n;
    if (closed) i += 1;
    return { value, closed };
  };

  while (i < n) {
    while (i < n && isSpace(q[i])) i += 1;
    if (i >= n) break;
    const start = i;
    if (q[i] === '"') {
      const { value, closed } = readQuoted();
      if (!closed) warnings.push('Unclosed quote: the rest of the query was searched as a phrase');
      tokens.push({ key: null, value, quoted: true, raw: q.slice(start, i) });
      continue;
    }
    const keyMatch = /^([A-Za-z]+):/.exec(q.slice(i, i + 16));
    if (keyMatch && KNOWN_KEYS.has(keyMatch[1]!.toLowerCase())) {
      const key = keyMatch[1]!.toLowerCase();
      i += keyMatch[0].length;
      if (q[i] === '"') {
        const { value, closed } = readQuoted();
        if (!closed) warnings.push(`Unclosed quote in ${key}: filter`);
        tokens.push({ key, value, quoted: true, raw: q.slice(start, i) });
      } else {
        const vStart = i;
        while (i < n && !isSpace(q[i])) i += 1;
        tokens.push({ key, value: q.slice(vStart, i), quoted: false, raw: q.slice(start, i) });
      }
      continue;
    }
    while (i < n && !isSpace(q[i])) i += 1;
    const word = q.slice(start, i);
    tokens.push({ key: null, value: word, quoted: false, raw: word });
  }
  return tokens;
}

function cleanValue(value: string, max: number): string {
  return value
    .normalize('NFC')
    .replace(CONTROL_CHARS, ' ')
    .replace(/\s+/g, ' ')
    .trim()
    .slice(0, max);
}

/**
 * Parses a search query. Supported: free text, "quoted phrases", `from:`,
 * `to:`, `subject:` (values may be quoted), `has:attachment`, `is:unread`,
 * `is:read`, `is:starred`, `in:inbox|archive|done|sent|drafts|trash|junk|spam`
 * (`done` = archive, `spam` = junk), `after:YYYY-MM-DD` (inclusive, from local
 * midnight) and `before:YYYY-MM-DD` (exclusive, until local midnight).
 *
 * Unknown `key:value` terms are searched as plain text (with a warning) so
 * nothing the owner typed silently disappears. Malformed values of known
 * filters (`is:banana`, `after:2026-02-30`, empty values) are ignored with a
 * warning. Negated terms (`-word`) are not supported and are ignored with a
 * warning rather than searched with the opposite meaning.
 */
export function parseSearchQuery(q: unknown, options: SearchParseOptions = {}): ParsedSearchQuery {
  const warnings: string[] = [];
  const filter = emptyFilter();
  const filters: Array<{ key: string; value: string }> = [];
  const maxLength = Math.max(1, options.maxLength ?? 512);
  const maxTerms = Math.max(1, options.maxTerms ?? 32);
  const maxTermLength = Math.max(1, options.maxTermLength ?? 128);

  let query = typeof q === 'string' ? q : '';
  if (typeof q !== 'string') warnings.push('Query was not text and was ignored');
  if (query.length > maxLength) {
    query = query.slice(0, maxLength);
    warnings.push(`Query was longer than ${maxLength} characters; the rest was ignored`);
  }
  query = query.replace(CONTROL_CHARS, ' ');

  let timezone = 'UTC';
  if (options.timezone !== undefined) {
    if (isValidTimeZone(options.timezone)) timezone = options.timezone;
    else warnings.push('Unknown timezone; dates were interpreted in UTC');
  }

  let tokens = tokenize(query, warnings);
  if (tokens.length > maxTerms) {
    tokens = tokens.slice(0, maxTerms);
    warnings.push(`Only the first ${maxTerms} terms were used`);
  }

  const textParts: string[] = [];
  const addText = (value: string, quoted: boolean): void => {
    const v = cleanValue(value, maxTermLength);
    if (v.length === 0) return;
    filter.text.push(v);
    textParts.push(quoted || /\s/.test(v) ? `"${v}"` : v);
  };

  for (const token of tokens) {
    if (token.key === null) {
      if (!token.quoted && token.value.startsWith('-') && token.value.length > 1) {
        warnings.push(
          `Excluding terms is not supported; "${shortForWarning(token.raw)}" was ignored`,
        );
        continue;
      }
      if (!token.quoted) {
        const unknown = /^([A-Za-z][A-Za-z0-9_-]*):(.+)$/.exec(token.value);
        if (unknown && !unknown[2]!.startsWith('//')) {
          warnings.push(`Unknown filter "${shortForWarning(unknown[1]!)}:" was searched as text`);
        }
      }
      addText(token.value, token.quoted);
      continue;
    }

    const key = token.key;
    const value = cleanValue(token.value, maxTermLength);
    const lower = value.toLowerCase();
    if (value.length === 0) {
      warnings.push(`Empty ${key}: filter was ignored`);
      continue;
    }
    switch (key) {
      case 'from':
      case 'to':
      case 'subject':
        filter[key].push(value);
        filters.push({ key, value });
        break;
      case 'has':
        if (lower === 'attachment' || lower === 'attachments') {
          filter.hasAttachment = true;
          filters.push({ key, value: 'attachment' });
        } else {
          warnings.push(`Unsupported has:${shortForWarning(value)} was ignored`);
        }
        break;
      case 'is':
        if (lower === 'unread' || lower === 'read') {
          if (filter.unread !== null && filter.unread !== (lower === 'unread')) {
            warnings.push('is:read and is:unread conflict; the last one was used');
          }
          filter.unread = lower === 'unread';
          filters.push({ key, value: lower });
        } else if (lower === 'starred') {
          filter.starred = true;
          filters.push({ key, value: lower });
        } else {
          warnings.push(`Unsupported is:${shortForWarning(value)} was ignored`);
        }
        break;
      case 'in': {
        const placement = PLACEMENTS[lower];
        if (placement === undefined) {
          warnings.push(`Unknown folder in:${shortForWarning(value)} was ignored`);
          break;
        }
        if (filter.placement !== null && filter.placement !== placement) {
          warnings.push('Several in: filters; the last one was used');
        }
        filter.placement = placement;
        filters.push({ key, value: placement ?? lower });
        break;
      }
      case 'after':
      case 'before': {
        const date = parseIsoDate(value);
        if (!date) {
          warnings.push(
            `${key}: needs a date like 2026-01-31; "${shortForWarning(value)}" was ignored`,
          );
          break;
        }
        const instant = localToInstant({ ...date, hour: 0, minute: 0 }, timezone);
        if (key === 'after')
          filter.after = filter.after === null ? instant : Math.max(filter.after, instant);
        else filter.before = filter.before === null ? instant : Math.min(filter.before, instant);
        filters.push({ key, value });
        break;
      }
      default:
        addText(token.raw, false);
    }
  }

  if (filter.after !== null && filter.before !== null && filter.after >= filter.before) {
    warnings.push('after: is not earlier than before:; nothing can match');
  }

  return {
    filter,
    interpreted: { text: textParts.join(' '), filters, warnings },
  };
}
