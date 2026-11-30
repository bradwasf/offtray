/**
 * Recognises quoted history in mail HTML and plain text. Detection only reads
 * markup and text; it never executes anything.
 */
import {
  childrenOf,
  getAttr,
  isElement,
  textContent,
  type P5ChildNode,
  type P5Element,
} from './dom';

export const QUOTE_ATTR = 'data-shm-quote';

/** Class names used by common clients for the quoted part of a reply or forward. */
const QUOTE_CLASSES = new Set([
  'gmail_quote',
  'gmail_quote_container',
  'gmail_extra',
  'yahoo_quoted',
  'protonmail_quote',
  'moz-cite-prefix',
  'moz-forward-container',
  'outlookmessageheader',
  'apple-mail-quote',
  'zmail_extra',
  'tutanota_quote',
]);

/** Element ids used by Outlook for the reply header and the quoted original. */
const QUOTE_IDS = new Set([
  'divrplyfwdmsg',
  'appendonsend',
  'mail-editor-reference-message-container',
]);

/**
 * Attribution lines that introduce quoted history. Localized variants of
 * "On <date>, <name> wrote:" plus separator lines. Bounded patterns only.
 */
const ATTRIBUTION_LINE = new RegExp(
  [
    String.raw`^On\b.{1,300}\bwrote:?$`,
    String.raw`^Am\b.{1,300}\bschrieb\b.{0,300}:?$`,
    String.raw`^Le\b.{1,300}\ba [\u00e9e]crit\s*:?$`,
    String.raw`^El\b.{1,300}\bescribi[\u00f3o]\s*:?$`,
    String.raw`^Il\b.{1,300}\bha scritto\s*:?$`,
    String.raw`^Op\b.{1,300}\bschreef\b.{0,300}:?$`,
    String.raw`^Em\b.{1,300}\bescreveu\s*:?$`,
    String.raw`^-{2,}\s*Original Message\s*-{2,}$`,
    String.raw`^-{2,}\s*Urspr[\u00fcu]ngliche Nachricht\s*-{2,}$`,
    String.raw`^-{2,}\s*Message d'origine\s*-{2,}$`,
  ].join('|'),
  'i',
);

export function isAttributionLine(line: string): boolean {
  const trimmed = line.trim();
  return trimmed.length > 0 && trimmed.length <= 700 && ATTRIBUTION_LINE.test(trimmed);
}

function classTokens(el: P5Element): string[] {
  const value = getAttr(el, 'class');
  if (!value) return [];
  return value
    .toLowerCase()
    .split(/\s+/)
    .filter((c) => c.length > 0)
    .map((c) => c.replace(/^x_/, ''));
}

/** True when the element itself is a quote container by tag, class or id. */
export function isQuoteContainer(el: P5Element): boolean {
  if (el.tagName === 'blockquote') return true;
  if (getAttr(el, QUOTE_ATTR) !== undefined) return true;
  if (classTokens(el).some((c) => QUOTE_CLASSES.has(c))) return true;
  const id = getAttr(el, 'id')?.toLowerCase().replace(/^x_/, '');
  return id !== undefined && QUOTE_IDS.has(id);
}

/** Outlook-style containers after which every following sibling is quoted history. */
export function startsTrailingQuote(el: P5Element): boolean {
  const id = getAttr(el, 'id')?.toLowerCase().replace(/^x_/, '');
  return id === 'divrplyfwdmsg' || id === 'appendonsend';
}

/** For each child, the next element sibling after it (linear time). */
export function nextElementSiblings(kids: readonly P5ChildNode[]): Array<P5Element | undefined> {
  const out = new Array<P5Element | undefined>(kids.length);
  let next: P5Element | undefined;
  for (let i = kids.length - 1; i >= 0; i -= 1) {
    out[i] = next;
    const kid = kids[i]!;
    if (isElement(kid)) next = kid;
  }
  return out;
}

const ATTRIBUTION_TAGS = new Set(['div', 'p', 'span']);

/**
 * True for a short block whose whole text is an attribution line and whose
 * next element sibling is a quote container.
 */
export function isAttributionBlock(el: P5Element, nextElement: P5Element | undefined): boolean {
  if (!ATTRIBUTION_TAGS.has(el.tagName)) return false;
  if (!nextElement || !isQuoteContainer(nextElement)) return false;
  if (childrenOf(el).some((c) => isElement(c) && !INLINE_IN_ATTRIBUTION.has(c.tagName))) {
    return false;
  }
  return isAttributionLine(textContent(el, 800).replace(/[\s\u00a0]+/g, ' '));
}

const INLINE_IN_ATTRIBUTION = new Set(['a', 'b', 'strong', 'i', 'em', 'span', 'br', 'font', 'u']);

/**
 * Removes quoted history from plain text: lines starting with `>` and
 * everything after an attribution line or an Outlook separator block.
 */
export function stripQuotedText(text: string): string {
  const lines = text.split(/\r?\n/);
  const kept: string[] = [];
  for (let i = 0; i < lines.length; i += 1) {
    const line = lines[i]!;
    const trimmed = line.trim();
    if (trimmed.startsWith('>')) continue;
    if (isAttributionLine(trimmed)) break;
    if (/^_{20,}$/.test(trimmed) && /^(From|Von|De|Da|Van):/i.test(lines[i + 1]?.trim() ?? '')) {
      break;
    }
    if (
      /^(From|Von|De):\s/i.test(trimmed) &&
      /^(Sent|Gesendet|Envoy[\u00e9e]|Date):\s/i.test(lines[i + 1]?.trim() ?? '')
    ) {
      break;
    }
    kept.push(line);
  }
  return kept.join('\n');
}
