/**
 * Minimal RFC 5322 / MIME structure parsing for the fake IMAP server: enough
 * to answer ENVELOPE, BODYSTRUCTURE and BODY[section] fetches for synthetic
 * test messages. Not a general-purpose or hostile-input parser.
 */
import { Raw, serialize as serializeValue, type ResponseValue } from './wire';

export interface HeaderLine {
  /** Lower-cased field name. */
  key: string;
  /** Unfolded value, raw (not decoded). */
  value: string;
  /** The original bytes of the field including folding and the trailing CRLF. */
  raw: Buffer;
}

export interface MimePart {
  /** Header block including the terminating blank line. */
  header: Buffer;
  body: Buffer;
  headers: HeaderLine[];
  type: string;
  subtype: string;
  params: Record<string, string>;
  children: MimePart[];
  /** Encapsulated message for message/rfc822 parts. */
  message: MimePart | null;
}

function splitHeader(raw: Buffer): { header: Buffer; body: Buffer } {
  const crlf = raw.indexOf('\r\n\r\n');
  const lf = raw.indexOf('\n\n');
  if (crlf >= 0 && (lf < 0 || crlf <= lf)) {
    return { header: raw.subarray(0, crlf + 4), body: raw.subarray(crlf + 4) };
  }
  if (lf >= 0) {
    return { header: raw.subarray(0, lf + 2), body: raw.subarray(lf + 2) };
  }
  return { header: raw, body: Buffer.alloc(0) };
}

export function parseHeaderLines(header: Buffer): HeaderLine[] {
  const lines: HeaderLine[] = [];
  const text = header.toString('latin1');
  const rawLines = text.split(/(?<=\n)/);
  let current: { start: string[] } | null = null;
  const flush = (): void => {
    if (!current) {
      return;
    }
    const joined = current.start.join('');
    const colon = joined.indexOf(':');
    if (colon > 0) {
      const key = joined.slice(0, colon).trim().toLowerCase();
      const value = Buffer.from(joined.slice(colon + 1), 'latin1')
        .toString('utf8')
        .replace(/\r?\n[ \t]+/g, ' ')
        .replace(/\r?\n$/, '')
        .trim();
      lines.push({ key, value, raw: Buffer.from(joined, 'latin1') });
    }
    current = null;
  };
  for (const line of rawLines) {
    if (line === '\r\n' || line === '\n') {
      break;
    }
    if ((line.startsWith(' ') || line.startsWith('\t')) && current) {
      current.start.push(line);
    } else {
      flush();
      current = { start: [line] };
    }
  }
  flush();
  return lines;
}

function parseContentType(value: string | undefined): {
  type: string;
  subtype: string;
  params: Record<string, string>;
} {
  if (!value) {
    return { type: 'text', subtype: 'plain', params: { charset: 'us-ascii' } };
  }
  const [mime = '', ...rest] = splitParams(value);
  const [type = 'text', subtype = 'plain'] = mime.toLowerCase().split('/');
  return { type, subtype, params: paramsOf(rest) };
}

function splitParams(value: string): string[] {
  const out: string[] = [];
  let cur = '';
  let quoted = false;
  for (const ch of value) {
    if (ch === '"') {
      quoted = !quoted;
      cur += ch;
    } else if (ch === ';' && !quoted) {
      out.push(cur.trim());
      cur = '';
    } else {
      cur += ch;
    }
  }
  if (cur.trim()) {
    out.push(cur.trim());
  }
  return out;
}

function paramsOf(pieces: string[]): Record<string, string> {
  const params: Record<string, string> = {};
  for (const piece of pieces) {
    const eq = piece.indexOf('=');
    if (eq <= 0) {
      continue;
    }
    const key = piece.slice(0, eq).trim().toLowerCase();
    let val = piece.slice(eq + 1).trim();
    if (val.startsWith('"') && val.endsWith('"')) {
      val = val.slice(1, -1);
    }
    params[key] = val;
  }
  return params;
}

export function headerValue(headers: HeaderLine[], key: string): string | undefined {
  return headers.find((h) => h.key === key)?.value;
}

export function parseMime(raw: Buffer, depth = 0): MimePart {
  const { header, body } = splitHeader(raw);
  const headers = parseHeaderLines(header);
  const ct = parseContentType(headerValue(headers, 'content-type'));
  const part: MimePart = { header, body, headers, ...ct, children: [], message: null };
  if (depth > 8) {
    return part;
  }
  if (ct.type === 'multipart' && ct.params.boundary) {
    const boundary = Buffer.from('--' + ct.params.boundary);
    const positions: number[] = [];
    let idx = body.indexOf(boundary);
    while (idx >= 0) {
      positions.push(idx);
      idx = body.indexOf(boundary, idx + boundary.length);
    }
    for (let i = 0; i + 1 < positions.length; i++) {
      const start = body.indexOf('\n', positions[i] ?? 0) + 1;
      let end = positions[i + 1] ?? body.length;
      // strip the CRLF preceding the next boundary
      if (body[end - 1] === 0x0a) {
        end--;
      }
      if (body[end - 1] === 0x0d) {
        end--;
      }
      if (start > 0 && end >= start) {
        part.children.push(parseMime(body.subarray(start, end), depth + 1));
      }
    }
  } else if (ct.type === 'message' && ct.subtype === 'rfc822') {
    part.message = parseMime(body, depth + 1);
  }
  return part;
}

/** Resolves a numeric part path (`1.2`) to a part, IMAP style. */
export function resolvePart(root: MimePart, path: number[]): MimePart | null {
  let node: MimePart = root;
  for (const index of path) {
    if (node.message) {
      node = node.message;
    }
    if (node.children.length === 0) {
      if (index !== 1) {
        return null;
      }
      continue;
    }
    const child = node.children[index - 1];
    if (!child) {
      return null;
    }
    node = child;
  }
  return node;
}

/* ---------------------------------------------------------------- addresses */

interface ParsedAddress {
  name: string | null;
  mailbox: string;
  host: string;
}

export function parseAddressList(value: string | undefined): ParsedAddress[] {
  if (!value) {
    return [];
  }
  const items: string[] = [];
  let cur = '';
  let quoted = false;
  let angle = 0;
  for (const ch of value) {
    if (ch === '"') {
      quoted = !quoted;
    } else if (!quoted && ch === '<') {
      angle++;
    } else if (!quoted && ch === '>') {
      angle--;
    }
    if (ch === ',' && !quoted && angle === 0) {
      items.push(cur);
      cur = '';
    } else {
      cur += ch;
    }
  }
  items.push(cur);
  const out: ParsedAddress[] = [];
  for (const item of items) {
    const trimmed = item.trim();
    if (!trimmed) {
      continue;
    }
    const angleMatch = /^(.*?)<([^>]*)>\s*$/.exec(trimmed);
    let name: string | null = null;
    let addr = trimmed;
    if (angleMatch) {
      name = (angleMatch[1] ?? '').trim().replace(/^"(.*)"$/, '$1') || null;
      addr = (angleMatch[2] ?? '').trim();
    }
    const at = addr.lastIndexOf('@');
    out.push({
      name,
      mailbox: at >= 0 ? addr.slice(0, at) : addr,
      host: at >= 0 ? addr.slice(at + 1) : '',
    });
  }
  return out;
}

function addressValue(list: ParsedAddress[]): ResponseValue {
  if (list.length === 0) {
    return null;
  }
  return list.map((a) => [a.name, null, a.mailbox, a.host]);
}

export function envelopeOf(part: MimePart): ResponseValue {
  const h = (key: string): string | null => headerValue(part.headers, key) ?? null;
  const from = parseAddressList(h('from') ?? undefined);
  const sender = h('sender') ? parseAddressList(h('sender') ?? undefined) : from;
  const replyTo = h('reply-to') ? parseAddressList(h('reply-to') ?? undefined) : from;
  return [
    h('date'),
    h('subject'),
    addressValue(from),
    addressValue(sender),
    addressValue(replyTo),
    addressValue(parseAddressList(h('to') ?? undefined)),
    addressValue(parseAddressList(h('cc') ?? undefined)),
    addressValue(parseAddressList(h('bcc') ?? undefined)),
    h('in-reply-to'),
    h('message-id'),
  ];
}

function paramList(params: Record<string, string>): ResponseValue {
  const entries = Object.entries(params);
  if (entries.length === 0) {
    return null;
  }
  return entries.flatMap(([k, v]) => [k.toUpperCase(), v]);
}

function dispositionOf(part: MimePart): ResponseValue {
  const value = headerValue(part.headers, 'content-disposition');
  if (!value) {
    return null;
  }
  const [kind = '', ...rest] = splitParams(value);
  return [kind.toUpperCase(), paramList(paramsOf(rest))];
}

function lineCount(body: Buffer): number {
  let lines = 0;
  for (const b of body) {
    if (b === 0x0a) {
      lines++;
    }
  }
  return lines;
}

/** BODYSTRUCTURE (extensible = true) or BODY (extensible = false). */
export function bodyStructureOf(part: MimePart, extensible: boolean): ResponseValue {
  if (part.type === 'multipart') {
    const children: ResponseValue[] = part.children.map((c) => bodyStructureOf(c, extensible));
    const fields: ResponseValue[] = [part.subtype.toUpperCase()];
    if (extensible) {
      fields.push(paramList(part.params), dispositionOf(part), null, null);
    }
    // children are concatenated without separators: ((...)(...) "MIXED" ...)
    const body = Buffer.concat([
      Buffer.from('('),
      ...children.map((c) => serializeValue(c)),
      Buffer.from(' '),
      ...fields.map((f, i) =>
        Buffer.concat([i > 0 ? Buffer.from(' ') : Buffer.alloc(0), serializeValue(f)]),
      ),
      Buffer.from(')'),
    ]);
    return new Raw(body);
  }
  const encoding = (headerValue(part.headers, 'content-transfer-encoding') ?? '7bit').toUpperCase();
  const fields: ResponseValue[] = [
    part.type.toUpperCase(),
    part.subtype.toUpperCase(),
    paramList(part.params),
    headerValue(part.headers, 'content-id') ?? null,
    headerValue(part.headers, 'content-description') ?? null,
    encoding,
    part.body.length,
  ];
  if (part.type === 'message' && part.subtype === 'rfc822' && part.message) {
    fields.push(
      envelopeOf(part.message),
      bodyStructureOf(part.message, extensible),
      lineCount(part.body),
    );
  } else if (part.type === 'text') {
    fields.push(lineCount(part.body));
  }
  if (extensible) {
    fields.push(null, dispositionOf(part), null, null);
  }
  return fields;
}
