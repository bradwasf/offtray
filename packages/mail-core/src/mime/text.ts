/**
 * Plain-text derivation for snippets, search and the text alternative of
 * outgoing mail. Uses a spec-compliant HTML parser and never resolves URLs.
 */
import {
  childrenOf,
  getAttr,
  isElement,
  isText,
  parseBody,
  type P5ChildNode,
  type P5Element,
} from '../html/dom';
import {
  isAttributionBlock,
  isQuoteContainer,
  nextElementSiblings,
  startsTrailingQuote,
  stripQuotedText,
} from '../html/quote-detect';
import {
  BREAK_RUN,
  CONTROL_CHARS_EXCEPT_WHITESPACE,
  INVISIBLE_CHARS,
  truncateChars,
  truncateGraphemes,
} from '../util/text';

const SKIP = new Set([
  'script',
  'style',
  'head',
  'title',
  'template',
  'noscript',
  'svg',
  'math',
  'object',
  'iframe',
  'frame',
  'frameset',
  'embed',
  'applet',
  'select',
  'textarea',
  'button',
  'audio',
  'video',
  'canvas',
  'map',
]);

/** Blocks separated from their surroundings by a blank line. */
const PARAGRAPH = new Set([
  'p',
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'ul',
  'ol',
  'dl',
  'blockquote',
  'table',
  'pre',
  'figure',
  'address',
]);

/** Blocks that start on a new line. */
const LINE = new Set([
  'article',
  'aside',
  'center',
  'dd',
  'details',
  'dialog',
  'div',
  'dt',
  'fieldset',
  'figcaption',
  'footer',
  'form',
  'header',
  'li',
  'main',
  'nav',
  'section',
  'summary',
  'tbody',
  'tfoot',
  'thead',
  'tr',
  'caption',
]);

/** Internal break markers, resolved after the walk (control characters never survive from input). */
const SOFT = '\u0001';
const HARD = '\u0002';

export interface HtmlToTextOptions {
  /** Leave out quoted history (blockquote, client quote containers, attribution lines). */
  skipQuotes?: boolean;
  /** Maximum output length in characters. Default 2,000,000. */
  maxLength?: number;
  /** Maximum input length in characters parsed. Default 4,000,000. */
  maxInputLength?: number;
}

/**
 * Converts (untrusted) HTML to readable plain text. Block elements become line
 * breaks, list items get a `- ` prefix, `pre` keeps its whitespace, and
 * non-rendered content (scripts, styles, SVG, form controls) is dropped.
 */
export function htmlToText(html: string, options: HtmlToTextOptions = {}): string {
  const maxLength = options.maxLength ?? 2_000_000;
  const body = parseBody(truncateChars(html, options.maxInputLength ?? 4_000_000));
  const parts: string[] = [];
  let length = 0;
  let last = HARD;
  const push = (value: string): void => {
    if (value.length === 0) return;
    parts.push(value);
    length += value.length;
    last = value[value.length - 1]!;
  };
  const atLineStart = (): boolean => last === SOFT || last === HARD || last === '\n';

  type Frame = { node: P5ChildNode; pre: boolean } | { close: string };
  const stack: Frame[] = [];
  const pushChildren = (el: P5Element | { childNodes: P5ChildNode[] }, pre: boolean): void => {
    const kids = 'tagName' in el ? childrenOf(el) : el.childNodes;
    let trailingQuote = false;
    const frames: Frame[] = [];
    const nextEls = nextElementSiblings(kids);
    for (let i = 0; i < kids.length; i += 1) {
      const kid = kids[i]!;
      if (options.skipQuotes && isElement(kid)) {
        if (trailingQuote) continue;
        if (startsTrailingQuote(kid)) {
          trailingQuote = true;
          continue;
        }
        if (isQuoteContainer(kid) || isAttributionBlock(kid, nextEls[i])) continue;
      }
      if (trailingQuote) continue;
      frames.push({ node: kid, pre });
    }
    for (let i = frames.length - 1; i >= 0; i -= 1) stack.push(frames[i]!);
  };
  pushChildren(body, false);

  while (stack.length > 0 && length < maxLength) {
    const frame = stack.pop()!;
    if ('close' in frame) {
      push(frame.close);
      continue;
    }
    const { node, pre } = frame;
    if (isText(node)) {
      const raw = node.value.replace(CONTROL_CHARS_EXCEPT_WHITESPACE, '');
      if (pre) {
        push(raw);
      } else {
        const collapsed = raw.replace(/[ \t\r\n\f]+/g, ' ');
        push(atLineStart() ? collapsed.replace(/^ +/, '') : collapsed);
      }
      continue;
    }
    if (!isElement(node)) continue;
    const tag = node.tagName;
    if (SKIP.has(tag)) continue;
    if (tag === 'br') {
      push('\n');
      continue;
    }
    if (tag === 'img') {
      const alt = getAttr(node, 'alt');
      if (alt && alt.trim().length > 0 && alt.length <= 200) push(alt.trim());
      continue;
    }
    if (tag === 'hr') {
      push(HARD);
      continue;
    }
    if (tag === 'td' || tag === 'th') {
      stack.push({ close: ' ' });
    } else if (PARAGRAPH.has(tag)) {
      push(HARD);
      stack.push({ close: HARD });
    } else if (LINE.has(tag)) {
      push(SOFT);
      stack.push({ close: SOFT });
    }
    if (tag === 'li') push('- ');
    pushChildren(node, pre || tag === 'pre' || tag === 'textarea');
  }

  const text = parts
    .join('')
    .replace(BREAK_RUN, (run) => {
      const newlines = (run.match(/\n/g) ?? []).length;
      const wanted = Math.min(2, Math.max(newlines, run.includes(HARD) ? 2 : 1));
      return '\n'.repeat(wanted);
    })
    .split('\n')
    .map((line) => line.replace(/[ \t\u00a0]+$/g, ''))
    .join('\n')
    .replace(/^\n+|\s+$/g, '');
  return truncateChars(text, maxLength);
}

export interface SnippetSource {
  text?: string | null;
  html?: string | null;
}

/**
 * A short, single-line preview: quoted history and invisible preheader padding
 * removed, whitespace collapsed, capped at `maxLength` grapheme clusters
 * (default 200). Prefers the plain-text body and falls back to the HTML.
 */
export function makeSnippet(source: SnippetSource, maxLength = 200): string {
  let text = '';
  if (typeof source.text === 'string' && source.text.trim().length > 0) {
    text = stripQuotedText(truncateChars(source.text, 100_000));
  } else if (typeof source.html === 'string' && source.html.length > 0) {
    text = htmlToText(source.html, {
      skipQuotes: true,
      maxLength: 100_000,
      maxInputLength: 1_000_000,
    });
  }
  const cleaned = text
    .replace(INVISIBLE_CHARS, '')
    // eslint-disable-next-line no-control-regex -- removing control characters
    .replace(/[\u0000-\u001f\u007f-\u009f]/g, ' ')
    .replace(/[\s\u00a0\u2000-\u200a\u2028\u2029\u202f\u205f\u3000]+/g, ' ')
    .trim();
  return truncateGraphemes(cleaned, maxLength).trim();
}
