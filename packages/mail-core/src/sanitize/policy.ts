/**
 * Allowlists for the two sanitizer profiles. Anything not listed here is
 * removed. Attribute values are validated by `validateAttribute`.
 */
import { CONTROL_CHARS, truncateChars } from '../util/text';
import { filterStyle, type StyleProfile } from './css';

export interface SanitizePolicy {
  profile: StyleProfile;
  allowedTags: ReadonlySet<string>;
  /** Attributes allowed per tag; `*` applies to every allowed tag. */
  attributes: Readonly<Record<string, readonly string[]>>;
  images: boolean;
  markQuotes: boolean;
}

/**
 * Elements removed together with everything inside them before the allowlist
 * runs: executable, embedding, form-control, metadata and foreign content.
 * Other disallowed elements are unwrapped (their text is kept).
 */
export const DROP_SUBTREE = new Set([
  'script',
  'style',
  'template',
  'svg',
  'math',
  'iframe',
  'frame',
  'frameset',
  'object',
  'embed',
  'applet',
  'noscript',
  'noembed',
  'noframes',
  'xmp',
  'plaintext',
  'title',
  'head',
  'meta',
  'link',
  'base',
  'audio',
  'video',
  'source',
  'track',
  'canvas',
  'map',
  'area',
  'input',
  'button',
  'select',
  'textarea',
  'option',
  'optgroup',
  'datalist',
  'output',
  'dialog',
  'portal',
  'slot',
  'param',
  'keygen',
  'menu',
  'image',
  'isindex',
  'listing',
  'fencedframe',
  'selectedcontent',
]);

const EMAIL_TAGS = [
  'a',
  'abbr',
  'acronym',
  'address',
  'article',
  'aside',
  'b',
  'bdi',
  'big',
  'blockquote',
  'br',
  'caption',
  'center',
  'cite',
  'code',
  'col',
  'colgroup',
  'dd',
  'del',
  'dfn',
  'div',
  'dl',
  'dt',
  'em',
  'figcaption',
  'figure',
  'font',
  'footer',
  'h1',
  'h2',
  'h3',
  'h4',
  'h5',
  'h6',
  'header',
  'hr',
  'i',
  'img',
  'ins',
  'kbd',
  'li',
  'main',
  'mark',
  'nav',
  'ol',
  'p',
  'pre',
  'q',
  's',
  'samp',
  'section',
  'small',
  'span',
  'strike',
  'strong',
  'sub',
  'sup',
  'table',
  'tbody',
  'td',
  'tfoot',
  'th',
  'thead',
  'time',
  'tr',
  'tt',
  'u',
  'ul',
  'var',
  'wbr',
];

const COMPOSE_TAGS = [
  'a',
  'b',
  'strong',
  'i',
  'em',
  'u',
  's',
  'strike',
  'del',
  'sub',
  'sup',
  'p',
  'br',
  'div',
  'span',
  'ul',
  'ol',
  'li',
  'blockquote',
  'pre',
  'code',
  'hr',
  'h1',
  'h2',
  'h3',
];

const TABLE_SECTION = ['align', 'valign', 'bgcolor', 'height'];

export const EMAIL_POLICY: SanitizePolicy = {
  profile: 'email',
  allowedTags: new Set(EMAIL_TAGS),
  attributes: {
    '*': ['dir', 'lang', 'title', 'style', 'align', 'data-shm-quote'],
    a: ['href', 'rel'],
    img: ['src', 'alt', 'width', 'height', 'border', 'hspace', 'vspace', 'data-shm-blocked'],
    table: ['width', 'height', 'border', 'cellpadding', 'cellspacing', 'bgcolor'],
    td: ['width', 'height', 'colspan', 'rowspan', 'valign', 'bgcolor', 'nowrap'],
    th: ['width', 'height', 'colspan', 'rowspan', 'valign', 'bgcolor', 'nowrap', 'scope'],
    tr: TABLE_SECTION,
    tbody: TABLE_SECTION,
    thead: TABLE_SECTION,
    tfoot: TABLE_SECTION,
    col: ['span', 'width', 'valign'],
    colgroup: ['span', 'width', 'valign'],
    font: ['color', 'face', 'size'],
    ol: ['start', 'type'],
    ul: ['type'],
    li: ['value'],
    hr: ['width', 'size', 'noshade', 'color'],
  },
  images: true,
  markQuotes: true,
};

export const COMPOSE_POLICY: SanitizePolicy = {
  profile: 'compose',
  allowedTags: new Set(COMPOSE_TAGS),
  attributes: {
    '*': ['dir', 'style'],
    a: ['href', 'rel'],
    ol: ['start'],
  },
  images: false,
  markQuotes: false,
};

export function attributesFor(policy: SanitizePolicy, tag: string): ReadonlySet<string> {
  return new Set([...(policy.attributes['*'] ?? []), ...(policy.attributes[tag] ?? [])]);
}

export const LINK_REL = 'noopener noreferrer nofollow';

const NUMBER = /^\d{1,4}$/;
const LENGTH = /^\d{1,5}(?:\.\d{1,3})?(?:%|px)?$/;
const COLOR = /^(?:#[0-9a-f]{3,8}|[a-z]{3,20})$/i;

const ENUMS: Record<string, ReadonlySet<string>> = {
  dir: new Set(['ltr', 'rtl', 'auto']),
  align: new Set(['left', 'right', 'center', 'justify', 'top', 'middle', 'bottom']),
  valign: new Set(['top', 'middle', 'bottom', 'baseline']),
  scope: new Set(['row', 'col', 'rowgroup', 'colgroup']),
};

/**
 * Validates and normalizes a non-URL attribute value. Returns the value to
 * keep, or null to drop the attribute. `href` and `src` are handled by the
 * URL module, `rel` is always set by the sanitizer.
 */
export function validateAttribute(
  tag: string,
  name: string,
  value: string,
  profile: StyleProfile,
): string | null {
  const v = value.trim();
  switch (name) {
    case 'dir':
    case 'align':
    case 'valign':
    case 'scope': {
      const lower = v.toLowerCase();
      return ENUMS[name]!.has(lower) ? lower : null;
    }
    case 'lang':
      return /^[a-z]{1,8}(?:-[a-z0-9]{1,8}){0,4}$/i.test(v) ? v : null;
    case 'title':
    case 'alt': {
      const cleaned = truncateChars(value.replace(CONTROL_CHARS, ' '), 1024);
      return cleaned;
    }
    case 'style': {
      const filtered = filterStyle(value, profile);
      return filtered.length > 0 ? filtered : null;
    }
    case 'width':
    case 'height':
      return LENGTH.test(v.toLowerCase()) ? v.toLowerCase() : null;
    case 'bgcolor':
    case 'color':
      return COLOR.test(v) ? v.toLowerCase() : null;
    case 'border':
    case 'cellpadding':
    case 'cellspacing':
    case 'colspan':
    case 'rowspan':
    case 'span':
    case 'start':
    case 'value':
    case 'hspace':
    case 'vspace':
      return NUMBER.test(v) ? String(Number(v)) : null;
    case 'size':
      if (tag === 'font') return /^[+-]?[1-7]$/.test(v) ? v : null;
      return NUMBER.test(v) ? String(Number(v)) : null;
    case 'face':
      return /^[\p{L}\p{N} ,\-_']{1,200}$/u.test(v) ? v : null;
    case 'type':
      if (tag === 'ol') return /^[1aAiI]$/.test(v) ? v : null;
      if (tag === 'ul')
        return ['disc', 'circle', 'square'].includes(v.toLowerCase()) ? v.toLowerCase() : null;
      return null;
    case 'nowrap':
    case 'noshade':
      return name;
    case 'data-shm-quote':
      return '1';
    case 'data-shm-blocked':
      return tag === 'img' && v === 'remote' ? 'remote' : null;
    default:
      return null;
  }
}
