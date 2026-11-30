/**
 * Independent safety oracle for sanitizer output. It re-parses the output with
 * parse5 exactly as the reader frame will (as the body of an HTML document)
 * and inspects the resulting tree. It deliberately does not reuse the
 * sanitizer's own verifier.
 */
import { html as html5, parse, serialize, type DefaultTreeAdapterTypes } from 'parse5';

type Node = DefaultTreeAdapterTypes.Node;
type Element = DefaultTreeAdapterTypes.Element;

const HTML_NS = html5.NS.HTML;
// eslint-disable-next-line no-control-regex -- the oracle looks for control characters
const CONTROLS = /[\u0000-\u001f\u007f]/;
// eslint-disable-next-line no-control-regex -- the oracle strips control characters
const WHITESPACE_AND_CONTROLS = /[\s\u0000-\u001f]/g;

const FORBIDDEN_ELEMENTS = new Set([
  'script',
  'style',
  'iframe',
  'frame',
  'frameset',
  'object',
  'embed',
  'applet',
  'form',
  'input',
  'button',
  'select',
  'textarea',
  'option',
  'meta',
  'link',
  'base',
  'svg',
  'math',
  'audio',
  'video',
  'source',
  'track',
  'template',
  'noscript',
  'image',
  'picture',
  'canvas',
  'map',
  'area',
  'dialog',
  'portal',
  'noembed',
  'noframes',
  'xmp',
  'plaintext',
  'title',
  'head',
  'body',
  'html',
  'isindex',
  'keygen',
  'param',
  'slot',
  'marquee',
  'bgsound',
  'blink',
  'layer',
  'ilayer',
  'xml',
  'set',
  'animate',
  'use',
  'foreignobject',
  'fencedframe',
  'details',
  'summary',
  'label',
]);

const FORBIDDEN_ATTRIBUTES = new Set([
  'srcset',
  'background',
  'ping',
  'action',
  'formaction',
  'poster',
  'lowsrc',
  'dynsrc',
  'data',
  'codebase',
  'srcdoc',
  'target',
  'http-equiv',
  'content',
  'manifest',
  'xmlns',
  'is',
  'id',
  'class',
  'name',
  'form',
  'longdesc',
  'usemap',
  'ismap',
  'cite',
  'profile',
  'archive',
  'classid',
  'sizes',
  'loading',
  'decoding',
  'fetchpriority',
  'referrerpolicy',
  'crossorigin',
  'integrity',
  'autofocus',
  'tabindex',
  'contenteditable',
  'draggable',
  'popover',
  'popovertarget',
  'slot',
  'xlink:href',
  'href:xlink',
  'attributename',
  'from',
  'to',
  'values',
  'by',
  'begin',
]);

const ALLOWED_DATA_ATTRIBUTES = new Set(['data-shm-quote', 'data-shm-blocked']);

const STYLE_FORBIDDEN_SUBSTRINGS = [
  'url(',
  'url (',
  'expression',
  '\\',
  '@import',
  'javascript',
  'vbscript',
  'image-set',
  '/*',
  '-moz-binding',
];
const STYLE_FORBIDDEN_PROPERTIES = new Set([
  'position',
  'z-index',
  'top',
  'left',
  'right',
  'bottom',
  'inset',
  'transform',
  'translate',
  'filter',
  'clip',
  'clip-path',
  'mask',
  'content',
  'cursor',
  'pointer-events',
  'behavior',
  '-moz-binding',
  'opacity',
  'visibility',
  'background-image',
  'list-style-image',
  'border-image',
  'animation',
  'transition',
  'src',
  'zoom',
]);

export interface OracleOptions {
  /** Permit `https:` image sources (allowRemoteImages mode). */
  allowRemoteHttpsImages?: boolean;
}

export function bodyOf(html: string): Element {
  const doc = parse(`<!DOCTYPE html><html><head></head><body>${html}`);
  const htmlEl = doc.childNodes.find((n) => n.nodeName === 'html') as Element;
  return htmlEl.childNodes.find((n) => n.nodeName === 'body') as Element;
}

function children(node: Node): Node[] {
  if ('content' in node && node.nodeName === 'template') return node.content.childNodes;
  return 'childNodes' in node ? node.childNodes : [];
}

function headChildren(html: string): number {
  const doc = parse(`<!DOCTYPE html><html><head></head><body>${html}`);
  const htmlEl = doc.childNodes.find((n) => n.nodeName === 'html') as Element;
  const head = htmlEl.childNodes.find((n) => n.nodeName === 'head') as Element;
  return head.childNodes.length;
}

/** Returns a list of violations (empty when the HTML is safe). */
export function findViolations(html: string, options: OracleOptions = {}): string[] {
  const problems: string[] = [];
  if (html.includes('\0')) problems.push('NUL byte in output');
  if (headChildren(html) > 0) problems.push('content would be placed in <head>');
  const body = bodyOf(html);
  const stack: Node[] = [...children(body)];
  while (stack.length > 0) {
    const node = stack.pop()!;
    if (node.nodeName === '#comment') problems.push('comment node');
    if (node.nodeName === '#documentType') problems.push('doctype node');
    if ('tagName' in node) {
      const el = node;
      if (el.namespaceURI !== HTML_NS) problems.push(`foreign element ${el.tagName}`);
      if (FORBIDDEN_ELEMENTS.has(el.tagName)) problems.push(`forbidden element <${el.tagName}>`);
      for (const attr of el.attrs) {
        const name = attr.prefix ? `${attr.prefix}:${attr.name}` : attr.name;
        const value = attr.value;
        const compact = value.replace(WHITESPACE_AND_CONTROLS, '').toLowerCase();
        if (attr.namespace) problems.push(`namespaced attribute ${name}`);
        if (name.startsWith('on')) problems.push(`event handler ${name}`);
        if (FORBIDDEN_ATTRIBUTES.has(name)) problems.push(`forbidden attribute ${name}`);
        if (name.startsWith('data-') && !ALLOWED_DATA_ATTRIBUTES.has(name)) {
          problems.push(`data attribute ${name}`);
        }
        if (name === 'href') {
          if (el.tagName !== 'a') problems.push(`href on <${el.tagName}>`);
          let url: URL | null = null;
          try {
            url = new URL(value);
          } catch {
            problems.push('unparseable or relative href');
          }
          if (url && !['http:', 'https:', 'mailto:'].includes(url.protocol)) {
            problems.push(`href scheme ${url.protocol}`);
          }
          if (CONTROLS.test(value)) problems.push('control character in href');
        } else if (name === 'src') {
          if (el.tagName !== 'img') problems.push(`src on <${el.tagName}>`);
          const dataOk = /^data:image\/(png|jpeg|gif|webp);base64,[A-Za-z0-9+/]+=*$/.test(value);
          let httpsOk = false;
          if (options.allowRemoteHttpsImages) {
            try {
              httpsOk = new URL(value).protocol === 'https:';
            } catch {
              httpsOk = false;
            }
          }
          if (!dataOk && !httpsOk) problems.push('disallowed img src');
        } else if (name === 'style') {
          for (const bad of STYLE_FORBIDDEN_SUBSTRINGS) {
            if (value.toLowerCase().includes(bad)) problems.push(`style contains ${bad}`);
          }
          for (const declaration of value.split(';')) {
            const property = declaration.split(':')[0]!.trim().toLowerCase();
            if (STYLE_FORBIDDEN_PROPERTIES.has(property))
              problems.push(`style property ${property}`);
            if (property.startsWith('--')) problems.push('custom property in style');
          }
          if (/margin[^;]*:\s*-|text-indent:\s*-/i.test(value))
            problems.push('negative offset in style');
        } else if (name !== 'title' && name !== 'alt') {
          if (/(java|vb)script:|data:|file:|blob:/.test(compact))
            problems.push(`URL-like value in ${name}`);
        }
      }
    }
    stack.push(...children(node));
  }
  return problems;
}

/** Serializing the parsed output reproduces it exactly (no parser-dependent mutation). */
export function isParseStable(html: string): boolean {
  return serialize(bodyOf(html)) === html;
}

export function countElements(html: string, tag: string): number {
  let count = 0;
  const stack: Node[] = [...children(bodyOf(html))];
  while (stack.length > 0) {
    const node = stack.pop()!;
    if ('tagName' in node && node.tagName === tag) count += 1;
    stack.push(...children(node));
  }
  return count;
}

export function elementsWithAttribute(html: string, attribute: string): Element[] {
  const out: Element[] = [];
  const stack: Node[] = [...children(bodyOf(html))];
  while (stack.length > 0) {
    const node = stack.pop()!;
    if ('tagName' in node && node.attrs.some((a) => a.name === attribute)) out.push(node);
    stack.push(...children(node));
  }
  return out;
}

export function textOf(html: string): string {
  let out = '';
  const stack: Node[] = [...children(bodyOf(html))].reverse();
  while (stack.length > 0) {
    const node = stack.pop()!;
    if (node.nodeName === '#text') out += (node as DefaultTreeAdapterTypes.TextNode).value;
    stack.push(...[...children(node)].reverse());
  }
  return out;
}
