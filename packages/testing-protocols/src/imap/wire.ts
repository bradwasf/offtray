/**
 * IMAP wire helpers for the fake server: command tokenizer, response value
 * formatting, sequence sets and date formats.
 */

/** One piece of a received command: text up to a literal marker, or literal bytes. */
export type CommandPart = { kind: 'text'; value: string } | { kind: 'literal'; value: Buffer };

export type Token =
  | { type: 'atom'; value: string }
  | { type: 'string'; value: Buffer }
  | { type: 'list'; items: Token[] };

export class ImapSyntaxError extends Error {}

/**
 * Tokenizes a complete command. Atoms keep bracketed sections and partial
 * specifiers intact (`BODY.PEEK[HEADER.FIELDS (A B)]<0.10>`), the way FETCH
 * items need them.
 */
export function tokenize(parts: CommandPart[]): Token[] {
  const root: Token[] = [];
  const stack: Token[][] = [root];
  const current = (): Token[] => {
    const top = stack[stack.length - 1];
    if (!top) {
      throw new ImapSyntaxError('unbalanced parentheses');
    }
    return top;
  };

  for (const part of parts) {
    if (part.kind === 'literal') {
      current().push({ type: 'string', value: part.value });
      continue;
    }
    const text = part.value;
    let i = 0;
    while (i < text.length) {
      const ch = text[i];
      if (ch === ' ') {
        i++;
      } else if (ch === '(') {
        const list: Token = { type: 'list', items: [] };
        current().push(list);
        stack.push(list.items);
        i++;
      } else if (ch === ')') {
        if (stack.length <= 1) {
          throw new ImapSyntaxError('unexpected )');
        }
        stack.pop();
        i++;
      } else if (ch === '"') {
        let j = i + 1;
        let value = '';
        while (j < text.length && text[j] !== '"') {
          if (text[j] === '\\' && j + 1 < text.length) {
            j++;
          }
          value += text[j];
          j++;
        }
        if (j >= text.length) {
          throw new ImapSyntaxError('unterminated quoted string');
        }
        current().push({ type: 'string', value: Buffer.from(value, 'utf8') });
        i = j + 1;
      } else if (ch === '{' || (ch === '~' && text[i + 1] === '{')) {
        // Literal marker at the end of a text part: the literal follows as its own part.
        const rest = text.slice(i);
        if (!/^~?\{\d+\+?\}$/.test(rest)) {
          throw new ImapSyntaxError('malformed literal marker');
        }
        i = text.length;
      } else {
        let j = i;
        let depth = 0;
        while (j < text.length) {
          const c = text[j];
          if (c === '[') {
            depth++;
          } else if (c === ']') {
            depth--;
          } else if (depth === 0 && (c === ' ' || c === '(' || c === ')')) {
            break;
          }
          j++;
        }
        current().push({ type: 'atom', value: text.slice(i, j) });
        i = j;
      }
    }
  }
  if (stack.length !== 1) {
    throw new ImapSyntaxError('unbalanced parentheses');
  }
  return root;
}

/** Text value of an atom or string token. */
export function tokenText(token: Token | undefined): string {
  if (!token) {
    throw new ImapSyntaxError('missing argument');
  }
  if (token.type === 'atom') {
    return token.value;
  }
  if (token.type === 'string') {
    return token.value.toString('utf8');
  }
  throw new ImapSyntaxError('expected a string');
}

export function tokenBytes(token: Token | undefined): Buffer {
  if (!token) {
    throw new ImapSyntaxError('missing argument');
  }
  if (token.type === 'string') {
    return token.value;
  }
  if (token.type === 'atom') {
    return Buffer.from(token.value, 'utf8');
  }
  throw new ImapSyntaxError('expected a string');
}

/** Raw response fragment: written verbatim. */
export class Raw {
  constructor(readonly value: string | Buffer) {}
}

export type ResponseValue = Raw | string | Buffer | number | null | ResponseValue[];

/** Serializes a response value: NIL, number, quoted string or literal, parenthesized list. */
export function serialize(value: ResponseValue): Buffer {
  const out: Buffer[] = [];
  const walk = (v: ResponseValue): void => {
    if (v === null) {
      out.push(Buffer.from('NIL'));
    } else if (v instanceof Raw) {
      out.push(typeof v.value === 'string' ? Buffer.from(v.value, 'utf8') : v.value);
    } else if (typeof v === 'number') {
      out.push(Buffer.from(String(v)));
    } else if (Array.isArray(v)) {
      out.push(Buffer.from('('));
      v.forEach((item, index) => {
        if (index > 0) {
          out.push(Buffer.from(' '));
        }
        walk(item);
      });
      out.push(Buffer.from(')'));
    } else {
      const bytes = typeof v === 'string' ? Buffer.from(v, 'utf8') : v;
      if (
        bytes.length < 1000 &&
        bytes.every((b) => b >= 0x20 && b <= 0x7e && b !== 0x22 && b !== 0x5c)
      ) {
        out.push(Buffer.from('"'), bytes, Buffer.from('"'));
      } else {
        out.push(Buffer.from(`{${bytes.length}}\r\n`), bytes);
      }
    }
  };
  walk(value);
  return Buffer.concat(out);
}

/* ------------------------------------------------------------ sequence sets */

/** Parses a sequence set against the largest number in use (`*`). */
export function parseSequenceSet(set: string, max: number): (n: number) => boolean {
  if (!/^(\d+|\*)(:(\d+|\*))?(,(\d+|\*)(:(\d+|\*))?)*$/.test(set)) {
    throw new ImapSyntaxError('invalid sequence set');
  }
  const ranges = set.split(',').map((piece) => {
    const [a, b] = piece.split(':');
    const lo = a === '*' ? max : Number(a);
    const hi = b === undefined ? lo : b === '*' ? max : Number(b);
    return [Math.min(lo, hi), Math.max(lo, hi)] as const;
  });
  return (n: number) => ranges.some(([lo, hi]) => n >= lo && n <= hi);
}

export function isSequenceSet(value: string): boolean {
  return /^(\d+|\*)(:(\d+|\*))?(,(\d+|\*)(:(\d+|\*))?)*$/.test(value);
}

/** Compacts numbers into a sequence set, preserving order of the given list. */
export function formatSequenceSet(numbers: number[]): string {
  const parts: string[] = [];
  let start: number | null = null;
  let prev: number | null = null;
  for (const n of numbers) {
    if (start !== null && prev !== null && n === prev + 1) {
      prev = n;
      continue;
    }
    if (start !== null && prev !== null) {
      parts.push(start === prev ? String(start) : `${start}:${prev}`);
    }
    start = n;
    prev = n;
  }
  if (start !== null && prev !== null) {
    parts.push(start === prev ? String(start) : `${start}:${prev}`);
  }
  return parts.join(',');
}

/* -------------------------------------------------------------------- dates */

const MONTHS = ['Jan', 'Feb', 'Mar', 'Apr', 'May', 'Jun', 'Jul', 'Aug', 'Sep', 'Oct', 'Nov', 'Dec'];

/** INTERNALDATE format, always in UTC: `01-Jan-2026 09:30:00 +0000`. */
export function formatInternalDate(date: Date): string {
  const dd = String(date.getUTCDate()).padStart(2, '0');
  const mon = MONTHS[date.getUTCMonth()] ?? 'Jan';
  const hh = String(date.getUTCHours()).padStart(2, '0');
  const mm = String(date.getUTCMinutes()).padStart(2, '0');
  const ss = String(date.getUTCSeconds()).padStart(2, '0');
  return `${dd}-${mon}-${date.getUTCFullYear()} ${hh}:${mm}:${ss} +0000`;
}

/** Parses `d-Mon-yyyy` (SEARCH dates) to the UTC midnight of that day. */
export function parseSearchDate(value: string): number {
  const match = /^(\d{1,2})-([A-Za-z]{3})-(\d{4})$/.exec(value);
  if (!match) {
    throw new ImapSyntaxError('invalid date');
  }
  const month = MONTHS.findIndex((m) => m.toLowerCase() === (match[2] ?? '').toLowerCase());
  if (month < 0) {
    throw new ImapSyntaxError('invalid date');
  }
  return Date.UTC(Number(match[3]), month, Number(match[1]));
}

/** Parses an APPEND date-time: `"01-Jan-2026 09:30:00 +0000"`. */
export function parseDateTime(value: string): Date {
  const match =
    /^\s?(\d{1,2})-([A-Za-z]{3})-(\d{4}) (\d{2}):(\d{2}):(\d{2}) ([+-])(\d{2})(\d{2})$/.exec(value);
  if (!match) {
    throw new ImapSyntaxError('invalid date-time');
  }
  const month = MONTHS.findIndex((m) => m.toLowerCase() === (match[2] ?? '').toLowerCase());
  const offset = (Number(match[8]) * 60 + Number(match[9])) * (match[7] === '-' ? -1 : 1);
  const utc = Date.UTC(
    Number(match[3]),
    month,
    Number(match[1]),
    Number(match[4]),
    Number(match[5]),
    Number(match[6]),
  );
  return new Date(utc - offset * 60_000);
}

export function utcDay(ms: number): number {
  const d = new Date(ms);
  return Date.UTC(d.getUTCFullYear(), d.getUTCMonth(), d.getUTCDate());
}
