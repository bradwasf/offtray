/**
 * The sanitizer pipeline shared by the reader and compose profiles.
 *
 *  1. Bound the input, parse it with parse5 (the WHATWG algorithm browsers
 *     use), drop comments, foreign (SVG/MathML) content and dangerous
 *     subtrees, flatten nesting beyond the depth limit, cap the element count
 *     and mark quoted history.
 *  2. Serialize that tree and run it through sanitize-html with a restrictive
 *     tag/attribute allowlist; a transform validates every attribute value,
 *     URL and inline style.
 *  3. Re-parse the result exactly as the reader frame will and re-serialize
 *     until the string is a fixed point, so what was checked is what the
 *     browser builds (closes parser-differential / mXSS gaps).
 *  4. Verify the final tree against the policy independently of step 2. Any
 *     violation replaces the output with escaped plain text.
 */
import sanitizeHtml from 'sanitize-html';
import {
  HTML_NS,
  childrenOf,
  getAttr,
  isElement,
  makeText,
  parseBody,
  serializeChildren,
  setAttr,
  textContent,
  walk,
  type P5ChildNode,
  type P5Element,
  type P5ParentNode,
} from '../html/dom';
import {
  QUOTE_ATTR,
  isAttributionBlock,
  isQuoteContainer,
  nextElementSiblings,
  startsTrailingQuote,
} from '../html/quote-detect';
import { htmlToText } from '../mime/text';
import { escapeHtml, truncateChars, utf8ByteLength } from '../util/text';
import {
  DROP_SUBTREE,
  LINK_REL,
  attributesFor,
  validateAttribute,
  type SanitizePolicy,
} from './policy';
import { decideImageSrc, sanitizeLinkHref, type InlineImage } from './url';

export interface PipelineLimits {
  maxInputChars: number;
  maxOutputBytes: number;
  maxDepth: number;
  maxElements: number;
  maxInlineImageBytes: number;
  maxInlineImagesTotalBytes: number;
}

export interface PipelineContext {
  allowRemoteImages: boolean;
  inlineImages: ReadonlyMap<string, InlineImage>;
  limits: PipelineLimits;
}

export interface PipelineResult {
  html: string;
  blockedRemoteImages: number;
  hasQuotedHistory: boolean;
  truncated: boolean;
  /** True when the HTML could not be kept and was replaced by escaped text. */
  degradedToText: boolean;
}

interface Counters {
  blockedRemoteImages: number;
  inlineBytes: number;
  truncated: boolean;
}

/* ------------------------------------------------------------ stage 1 */

function prepareTree(
  body: P5Element,
  policy: SanitizePolicy,
  limits: PipelineLimits,
  counters: Counters,
): void {
  const removals: Array<{ parent: P5ParentNode; node: P5ChildNode }> = [];
  let elements = 0;
  let overflow = false;
  walk(body, (node, depth) => {
    const parent = node.parentNode;
    if (!parent) return 'skip';
    if (overflow) {
      removals.push({ parent, node });
      return 'skip';
    }
    if (node.nodeName === '#comment' || node.nodeName === '#documentType') {
      removals.push({ parent, node });
      return 'skip';
    }
    if (!isElement(node)) return undefined;
    if (node.namespaceURI !== HTML_NS || DROP_SUBTREE.has(node.tagName)) {
      removals.push({ parent, node });
      return 'skip';
    }
    elements += 1;
    if (elements > limits.maxElements) {
      overflow = true;
      counters.truncated = true;
      removals.push({ parent, node });
      return 'skip';
    }
    if (depth >= limits.maxDepth && childrenOf(node).length > 0) {
      const text = textContent(node, 100_000);
      node.childNodes = text.length > 0 ? [makeText(text, node)] : [];
      counters.truncated = true;
      return 'skip';
    }
    return undefined;
  });
  for (const { parent, node } of removals) {
    const list = childrenOf(parent);
    const index = list.indexOf(node);
    if (index >= 0) list.splice(index, 1);
  }
  if (policy.markQuotes) markQuotes(body);
}

function markChildren(parent: P5ParentNode): void {
  const kids = childrenOf(parent);
  const nextEls = nextElementSiblings(kids);
  let trailing = false;
  for (let i = 0; i < kids.length; i += 1) {
    const kid = kids[i]!;
    if (!isElement(kid)) continue;
    if (
      trailing ||
      startsTrailingQuote(kid) ||
      isQuoteContainer(kid) ||
      isAttributionBlock(kid, nextEls[i])
    ) {
      setAttr(kid, QUOTE_ATTR, '1');
      if (startsTrailingQuote(kid)) trailing = true;
    }
  }
}

function markQuotes(body: P5Element): void {
  markChildren(body);
  walk(body, (node) => {
    if (isElement(node)) markChildren(node);
  });
}

/* ------------------------------------------------------------ stage 2 */

function transformAttributes(
  policy: SanitizePolicy,
  ctx: PipelineContext,
  counters: Counters,
): sanitizeHtml.Transformer {
  return (tagName, attribs) => {
    const tag = tagName.toLowerCase();
    if (!policy.allowedTags.has(tag)) return { tagName: tag, attribs: {} };
    const allowed = attributesFor(policy, tag);
    const out: sanitizeHtml.Attributes = {};
    for (const [rawName, value] of Object.entries(attribs)) {
      const name = rawName.toLowerCase();
      if (!allowed.has(name) || name === 'href' || name === 'src' || name === 'rel') continue;
      const kept = validateAttribute(tag, name, value, policy.profile);
      if (kept !== null) out[name] = kept;
    }
    if (tag === 'a') {
      const href = sanitizeLinkHref(attribs.href);
      if (href !== null) out.href = href;
      out.rel = LINK_REL;
    }
    if (tag === 'img' && policy.images) {
      const decision = decideImageSrc(attribs.src, {
        allowRemoteImages: ctx.allowRemoteImages,
        inlineImages: ctx.inlineImages,
        maxInlineImageBytes: ctx.limits.maxInlineImageBytes,
      });
      if (decision.kind === 'data') {
        if (counters.inlineBytes + decision.bytes <= ctx.limits.maxInlineImagesTotalBytes) {
          counters.inlineBytes += decision.bytes;
          out.src = decision.src;
        }
      } else if (decision.kind === 'remote_allowed') {
        out.src = decision.src;
      } else if (decision.kind === 'remote_blocked') {
        counters.blockedRemoteImages += 1;
        out['data-shm-blocked'] = 'remote';
      }
    }
    return { tagName: tag, attribs: out };
  };
}

function runAllowlist(
  html: string,
  policy: SanitizePolicy,
  ctx: PipelineContext,
  counters: Counters,
): string {
  const allowedAttributes: Record<string, string[]> = {};
  for (const [tag, names] of Object.entries(policy.attributes)) {
    allowedAttributes[tag] = [...names, ...(tag === 'img' && policy.images ? ['src'] : [])];
  }
  return sanitizeHtml(html, {
    allowedTags: [...policy.allowedTags],
    allowedAttributes,
    allowedSchemes: ['http', 'https', 'mailto'],
    allowedSchemesByTag: { img: ['https', 'data'] },
    allowedSchemesAppliedToAttributes: ['href', 'src', 'cite'],
    allowProtocolRelative: false,
    disallowedTagsMode: 'discard',
    nonTextTags: [...DROP_SUBTREE],
    parseStyleAttributes: false,
    enforceHtmlBoundary: false,
    nestingLimit: ctx.limits.maxDepth + 8,
    parser: { lowerCaseTags: true, lowerCaseAttributeNames: true, decodeEntities: true },
    transformTags: { '*': transformAttributes(policy, ctx, counters) },
  });
}

/* ------------------------------------------------------------ stage 3/4 */

/** Re-parses as the reader frame does and re-serializes until stable. */
function canonicalize(html: string): { html: string; body: P5Element } | null {
  let current = html;
  for (let i = 0; i < 4; i += 1) {
    const body = parseBody(current, true);
    const next = serializeChildren(body);
    if (next === current) return { html: current, body };
    current = next;
  }
  return null;
}

function isCanonicalHttpsUrl(value: string): boolean {
  try {
    const url = new URL(value);
    return url.protocol === 'https:' && url.href === value && !url.username && !url.password;
  } catch {
    return false;
  }
}

const DATA_IMAGE_SRC = /^data:image\/(?:png|jpeg|gif|webp);base64,[A-Za-z0-9+/]+={0,2}$/;

/** Independent check of the final tree. Returns null on any violation. */
export function verifyTree(
  body: P5Element,
  policy: SanitizePolicy,
  allowRemoteImages: boolean,
): { hasQuotedHistory: boolean } | null {
  let ok = true;
  let hasQuotedHistory = false;
  walk(body, (node) => {
    if (!ok) return 'skip';
    if (node.nodeName === '#text') return undefined;
    if (!isElement(node)) {
      ok = false;
      return 'skip';
    }
    if (node.namespaceURI !== HTML_NS || !policy.allowedTags.has(node.tagName)) {
      ok = false;
      return 'skip';
    }
    const allowed = attributesFor(policy, node.tagName);
    for (const attr of node.attrs) {
      const name = attr.name;
      if (attr.namespace || attr.prefix || !allowed.has(name) || name.startsWith('on')) {
        ok = false;
        break;
      }
      if (name === 'href') {
        if (node.tagName !== 'a' || sanitizeLinkHref(attr.value) !== attr.value) ok = false;
      } else if (name === 'src') {
        const remoteOk = allowRemoteImages && isCanonicalHttpsUrl(attr.value);
        if (node.tagName !== 'img' || !(DATA_IMAGE_SRC.test(attr.value) || remoteOk)) ok = false;
      } else if (name === 'rel') {
        if (attr.value !== LINK_REL) ok = false;
      } else if (validateAttribute(node.tagName, name, attr.value, policy.profile) !== attr.value) {
        ok = false;
      }
      if (!ok) break;
    }
    if (getAttr(node, QUOTE_ATTR) !== undefined) hasQuotedHistory = true;
    return ok ? undefined : 'skip';
  });
  return ok ? { hasQuotedHistory } : null;
}

function textFallback(
  source: string,
  maxOutputBytes: number,
): { html: string; truncated: boolean } {
  let text = htmlToText(source, { maxLength: Math.max(0, Math.floor(maxOutputBytes / 2)) });
  let truncated = false;
  for (;;) {
    const escaped = text
      .split('\n')
      .map((line) => escapeHtml(line))
      .join('<br>');
    // Canonical form, so sanitizing the fallback again is a no-op.
    const html = serializeChildren(parseBody(escaped, true));
    if (utf8ByteLength(html) <= maxOutputBytes) return { html, truncated };
    text = truncateChars(text, Math.floor(text.length / 2));
    truncated = true;
  }
}

function runOnce(
  input: string,
  policy: SanitizePolicy,
  ctx: PipelineContext,
): PipelineResult & { tooLarge: boolean } {
  const counters: Counters = { blockedRemoteImages: 0, inlineBytes: 0, truncated: false };
  let source = input;
  if (source.length > ctx.limits.maxInputChars) {
    source = truncateChars(source, ctx.limits.maxInputChars);
    counters.truncated = true;
  }
  source = source.replace(/\0/g, '');

  // Parsed as the body of a document, exactly like the canonical re-parse, so
  // leading whitespace and stray head elements are treated the same way.
  const body = parseBody(source, true);
  prepareTree(body, policy, ctx.limits, counters);
  const prepared = serializeChildren(body);
  const allowlisted = runAllowlist(prepared, policy, ctx, counters);
  const canonical = canonicalize(allowlisted);
  const verified = canonical ? verifyTree(canonical.body, policy, ctx.allowRemoteImages) : null;
  if (!canonical || !verified) {
    const fallback = textFallback(allowlisted, ctx.limits.maxOutputBytes);
    return {
      html: fallback.html,
      blockedRemoteImages: counters.blockedRemoteImages,
      hasQuotedHistory: false,
      truncated: counters.truncated || fallback.truncated,
      degradedToText: true,
      tooLarge: false,
    };
  }
  return {
    html: canonical.html,
    blockedRemoteImages: counters.blockedRemoteImages,
    hasQuotedHistory: verified.hasQuotedHistory,
    truncated: counters.truncated,
    degradedToText: false,
    tooLarge: utf8ByteLength(canonical.html) > ctx.limits.maxOutputBytes,
  };
}

export function runPipeline(
  html: string,
  policy: SanitizePolicy,
  ctx: PipelineContext,
): PipelineResult {
  if (typeof html !== 'string' || html.length === 0) {
    return {
      html: '',
      blockedRemoteImages: 0,
      hasQuotedHistory: false,
      truncated: false,
      degradedToText: false,
    };
  }
  const first = runOnce(html, policy, ctx);
  if (!first.tooLarge) return stripFlag(first);

  // Too large: retry without embedded images, then fall back to bounded text.
  const second = runOnce(html, policy, {
    ...ctx,
    inlineImages: new Map(),
    limits: { ...ctx.limits, maxInlineImageBytes: 0, maxInlineImagesTotalBytes: 0 },
  });
  if (!second.tooLarge) return { ...stripFlag(second), truncated: true };
  const fallback = textFallback(second.html, ctx.limits.maxOutputBytes);
  return {
    html: fallback.html,
    blockedRemoteImages: second.blockedRemoteImages,
    hasQuotedHistory: false,
    truncated: true,
    degradedToText: true,
  };
}

function stripFlag(result: PipelineResult & { tooLarge: boolean }): PipelineResult {
  return {
    html: result.html,
    blockedRemoteImages: result.blockedRemoteImages,
    hasQuotedHistory: result.hasQuotedHistory,
    truncated: result.truncated,
    degradedToText: result.degradedToText,
  };
}
