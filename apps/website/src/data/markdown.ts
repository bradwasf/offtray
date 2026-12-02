// Just enough Markdown for the repository's own documents: headings, GitHub
// tables, lists, paragraphs and inline code, emphasis and links. The output is
// a small tree that the renderer escapes; no HTML from a document is ever
// passed through.
import { type Identity, SiteDataError, githubUrl, resolveFromDoc } from './repo';

export type Inline =
  | { readonly t: 'text'; readonly v: string }
  | { readonly t: 'code'; readonly v: string }
  | { readonly t: 'strong'; readonly c: readonly Inline[] }
  | { readonly t: 'em'; readonly c: readonly Inline[] }
  | { readonly t: 'link'; readonly href: string; readonly c: readonly Inline[] };

/** Turns a link target found in a document into the URL the site uses. */
export type LinkResolver = (href: string) => string;

/**
 * Links inside a repository document: relative paths become GitHub URLs
 * (and must exist), `https:` links are kept, anything else is rejected.
 */
export function repoLinkResolver(identity: Identity, docPath: string, root?: string): LinkResolver {
  return (href) => {
    if (/^https:\/\//.test(href)) return href;
    if (/^[a-z][a-z0-9+.-]*:/i.test(href) || href.startsWith('//')) {
      throw new SiteDataError(`${docPath}: unsupported link ${href}`);
    }
    return githubUrl(identity, resolveFromDoc(docPath, href), root);
  };
}

export function parseInline(source: string, resolve: LinkResolver): Inline[] {
  const out: Inline[] = [];
  let text = '';
  const flush = () => {
    if (text) out.push({ t: 'text', v: text });
    text = '';
  };
  let i = 0;
  while (i < source.length) {
    const ch = source[i];
    const rest = source.slice(i);
    if (ch === '\\' && i + 1 < source.length && /[\\`*_[\]()|<>#!-]/.test(source[i + 1] ?? '')) {
      text += source[i + 1];
      i += 2;
      continue;
    }
    if (ch === '`') {
      const ticks = /^`+/.exec(rest)?.[0] ?? '`';
      const end = source.indexOf(ticks, i + ticks.length);
      if (end > 0) {
        flush();
        out.push({ t: 'code', v: source.slice(i + ticks.length, end).trim() });
        i = end + ticks.length;
        continue;
      }
    }
    if (rest.startsWith('**')) {
      const end = source.indexOf('**', i + 2);
      if (end > i + 2) {
        flush();
        out.push({ t: 'strong', c: parseInline(source.slice(i + 2, end), resolve) });
        i = end + 2;
        continue;
      }
    }
    if ((ch === '*' || ch === '_') && /^[*_]\S/.test(rest) && !/\w/.test(source[i - 1] ?? '')) {
      const end = source.indexOf(ch, i + 1);
      if (end > i + 1 && !/\w/.test(source[end + 1] ?? '')) {
        flush();
        out.push({ t: 'em', c: parseInline(source.slice(i + 1, end), resolve) });
        i = end + 1;
        continue;
      }
    }
    if (ch === '[') {
      const link = /^\[((?:[^\]\\]|\\.)*)\]\(([^)\s]+)\)/.exec(rest);
      if (link) {
        flush();
        out.push({
          t: 'link',
          href: resolve(link[2] ?? ''),
          c: parseInline(link[1] ?? '', resolve),
        });
        i += link[0].length;
        continue;
      }
    }
    if (ch === '<') {
      const auto = /^<(https:\/\/[^>\s]+)>/.exec(rest);
      if (auto?.[1]) {
        flush();
        out.push({ t: 'link', href: auto[1], c: [{ t: 'text', v: auto[1] }] });
        i += auto[0].length;
        continue;
      }
    }
    text += ch;
    i += 1;
  }
  flush();
  return out;
}

/** The visible text of inline nodes. */
export function plainText(nodes: readonly Inline[]): string {
  return nodes
    .map((n) => (n.t === 'text' || n.t === 'code' ? n.v : plainText(n.c)))
    .join('')
    .trim();
}

/** Splits a table row on unescaped pipes that are not inside code spans. */
export function splitRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, '').replace(/\|$/, '');
  const cells: string[] = [];
  let cell = '';
  let inCode = false;
  for (let i = 0; i < trimmed.length; i++) {
    const ch = trimmed[i];
    if (ch === '\\' && trimmed[i + 1] === '|') {
      cell += '\\|';
      i += 1;
    } else if (ch === '`') {
      inCode = !inCode;
      cell += ch;
    } else if (ch === '|' && !inCode) {
      cells.push(cell.trim());
      cell = '';
    } else {
      cell += ch;
    }
  }
  cells.push(cell.trim());
  return cells;
}

export interface Table {
  readonly headers: readonly string[];
  readonly rows: readonly (readonly string[])[];
}

const isSeparator = (line: string) => /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/.test(line);

/** Every GitHub-style table in a block of Markdown, raw cell text. */
export function parseTables(markdown: string): Table[] {
  const lines = markdown.split(/\r?\n/);
  const tables: Table[] = [];
  for (let i = 0; i + 1 < lines.length; i++) {
    const head = lines[i] ?? '';
    if (!head.trim().startsWith('|') || !isSeparator(lines[i + 1] ?? '')) continue;
    const headers = splitRow(head);
    const rows: string[][] = [];
    let j = i + 2;
    for (; j < lines.length && (lines[j] ?? '').trim().startsWith('|'); j++) {
      const cells = splitRow(lines[j] ?? '');
      if (cells.length !== headers.length) {
        throw new SiteDataError(
          `table row has ${cells.length} cells, header has ${headers.length}`,
        );
      }
      rows.push(cells);
    }
    tables.push({ headers, rows });
    i = j - 1;
  }
  return tables;
}

/**
 * The body of the section under the first heading whose text matches, up to
 * the next heading of the same or a higher level.
 */
export function section(markdown: string, heading: string | RegExp): string {
  const lines = markdown.split(/\r?\n/);
  let level = 0;
  let start = -1;
  let inFence = false;
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i] ?? '';
    if (/^\s*```/.test(line)) inFence = !inFence;
    if (inFence) continue;
    const m = /^(#{1,6})\s+(.*?)\s*#*\s*$/.exec(line);
    if (!m) continue;
    const depth = (m[1] ?? '').length;
    if (start >= 0 && depth <= level) return lines.slice(start, i).join('\n');
    const text = m[2] ?? '';
    if (start < 0 && (typeof heading === 'string' ? text === heading : heading.test(text))) {
      level = depth;
      start = i + 1;
    }
  }
  if (start < 0) throw new SiteDataError(`heading not found: ${String(heading)}`);
  return lines.slice(start).join('\n');
}

export type Block =
  | { readonly kind: 'p'; readonly text: readonly Inline[] }
  | { readonly kind: 'list'; readonly items: readonly (readonly Inline[])[] };

/** Paragraphs and flat bullet lists (continuation lines are joined). */
export function parseBlocks(markdown: string, resolve: LinkResolver): Block[] {
  const blocks: Block[] = [];
  let para: string[] = [];
  let items: string[] = [];
  const flushPara = () => {
    if (para.length) blocks.push({ kind: 'p', text: parseInline(para.join(' '), resolve) });
    para = [];
  };
  const flushList = () => {
    if (items.length) {
      blocks.push({ kind: 'list', items: items.map((item) => parseInline(item, resolve)) });
    }
    items = [];
  };
  for (const raw of markdown.split(/\r?\n/)) {
    const line = raw.trimEnd();
    const bullet = /^[-*]\s+(.*)$/.exec(line);
    if (bullet) {
      flushPara();
      items.push(bullet[1] ?? '');
    } else if (line.trim() === '') {
      flushPara();
      // A blank line inside a list only separates items; a paragraph ends it.
    } else if (items.length && /^\s{2,}\S/.test(line) && para.length === 0) {
      items[items.length - 1] += ` ${line.trim()}`;
    } else {
      flushList();
      para.push(line.trim());
    }
  }
  flushPara();
  flushList();
  return blocks;
}
