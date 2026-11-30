/**
 * Inline `style` filtering. Stylesheets (`<style>`, `<link>`) are never kept;
 * inline declarations pass only through a strict property allowlist with a
 * typed value grammar checked on the css-tree AST, and are re-serialized from
 * that AST, so comments, escapes and unparsed tokens never reach the output.
 */
import { generate, parse, type CssNode, type Declaration } from 'css-tree';

export type StyleProfile = 'email' | 'compose';

const BOX_SIDES = ['', '-top', '-right', '-bottom', '-left'];

const EMAIL_PROPERTIES = new Set<string>([
  'color',
  'background-color',
  'font',
  'font-family',
  'font-size',
  'font-style',
  'font-variant',
  'font-weight',
  'line-height',
  'letter-spacing',
  'word-spacing',
  'text-align',
  'text-decoration',
  'text-decoration-line',
  'text-decoration-color',
  'text-decoration-style',
  'text-transform',
  'text-indent',
  'vertical-align',
  'white-space',
  'word-break',
  'word-wrap',
  'overflow-wrap',
  'direction',
  'width',
  'height',
  'min-width',
  'max-width',
  'min-height',
  'max-height',
  'display',
  'float',
  'clear',
  'table-layout',
  'border-collapse',
  'border-spacing',
  'caption-side',
  'empty-cells',
  'list-style-type',
  'list-style-position',
  'overflow',
  'overflow-x',
  'overflow-y',
  'box-sizing',
  'border-radius',
  ...BOX_SIDES.map((s) => `margin${s}`),
  ...BOX_SIDES.map((s) => `padding${s}`),
  ...BOX_SIDES.flatMap((s) => [
    `border${s}`,
    `border${s}-width`,
    `border${s}-style`,
    `border${s}-color`,
  ]),
]);

const COMPOSE_PROPERTIES = new Set<string>([
  'color',
  'background-color',
  'font-family',
  'font-size',
  'font-style',
  'font-weight',
  'text-align',
  'text-decoration',
  'text-decoration-line',
]);

/** Properties whose identifiers must come from a closed set. */
const KEYWORDS: Record<string, ReadonlySet<string>> = {
  display: new Set([
    'block',
    'inline',
    'inline-block',
    'table',
    'inline-table',
    'table-row',
    'table-cell',
    'table-row-group',
    'table-header-group',
    'table-footer-group',
    'table-column',
    'table-column-group',
    'table-caption',
    'list-item',
    'none',
    'flex',
    'inline-flex',
  ]),
  overflow: new Set(['visible', 'hidden', 'auto', 'scroll', 'clip']),
  'overflow-x': new Set(['visible', 'hidden', 'auto', 'scroll', 'clip']),
  'overflow-y': new Set(['visible', 'hidden', 'auto', 'scroll', 'clip']),
  float: new Set(['left', 'right', 'none']),
  clear: new Set(['left', 'right', 'both', 'none']),
  'text-align': new Set(['left', 'right', 'center', 'justify', 'start', 'end', 'inherit']),
  direction: new Set(['ltr', 'rtl']),
  'white-space': new Set(['normal', 'nowrap', 'pre', 'pre-wrap', 'pre-line', 'break-spaces']),
  'table-layout': new Set(['auto', 'fixed']),
  'border-collapse': new Set(['collapse', 'separate']),
  'box-sizing': new Set(['content-box', 'border-box']),
};

const UNITS = new Set([
  'px',
  'pt',
  'pc',
  'em',
  'rem',
  'ex',
  'ch',
  'cm',
  'mm',
  'in',
  'q',
  'vw',
  'vh',
  'vmin',
  'vmax',
]);
const COLOR_FUNCTIONS = new Set(['rgb', 'rgba', 'hsl', 'hsla']);
const IDENT = /^-?[a-z_][a-z0-9_-]{0,63}$/i;
const FONT_STRING = /^[\p{L}\p{N} _\-.&']{1,100}$/u;

/** Upper bound on an inline style attribute we are willing to parse. */
export const MAX_STYLE_LENGTH = 4096;
const MAX_DECLARATIONS = 64;

function isNegative(text: string): boolean {
  return text.trim().startsWith('-');
}

function checkFunctionArgs(node: CssNode): boolean {
  if (node.type !== 'Function') return false;
  let ok = true;
  node.children.forEach((child) => {
    if (!ok) return;
    switch (child.type) {
      case 'Number':
      case 'Percentage':
        ok = !isNegative(child.value);
        break;
      case 'Dimension':
        ok = child.unit.toLowerCase() === 'deg' && !isNegative(child.value);
        break;
      case 'Operator':
        ok = child.value === ',' || child.value === '/';
        break;
      case 'Identifier':
        ok = child.name.toLowerCase() === 'none';
        break;
      default:
        ok = false;
    }
  });
  return ok;
}

function valueIsSafe(property: string, value: CssNode): boolean {
  if (value.type !== 'Value') return false;
  const keywords = KEYWORDS[property];
  let ok = true;
  let count = 0;
  value.children.forEach((node) => {
    if (!ok) return;
    count += 1;
    if (count > 16) {
      ok = false;
      return;
    }
    switch (node.type) {
      case 'Identifier': {
        const name = node.name.toLowerCase();
        ok = IDENT.test(node.name) && !name.startsWith('--') && (!keywords || keywords.has(name));
        break;
      }
      case 'Number':
        ok = !keywords && !isNegative(node.value);
        break;
      case 'Percentage':
        ok = !keywords && !isNegative(node.value);
        break;
      case 'Dimension':
        ok = !keywords && UNITS.has(node.unit.toLowerCase()) && !isNegative(node.value);
        break;
      case 'Hash':
        ok = !keywords && /^[0-9a-f]{3,8}$/i.test(node.value);
        break;
      case 'String':
        ok = (property === 'font-family' || property === 'font') && FONT_STRING.test(node.value);
        break;
      case 'Operator':
        ok = node.value === ',' || node.value === '/';
        break;
      case 'Function':
        ok = !keywords && COLOR_FUNCTIONS.has(node.name.toLowerCase()) && checkFunctionArgs(node);
        break;
      default:
        // Url, Raw, Parentheses, Brackets, UnicodeRange, unknown functions ...
        ok = false;
    }
  });
  return ok && count > 0;
}

/**
 * Filters an inline style attribute to the allowlisted declarations and
 * returns their canonical serialization (`prop:value;prop:value`), or an
 * empty string. Rejected outright: any backslash (escape tricks), `url(`,
 * `expression`, `@` rules, overlong input, positioning, z-index, transforms,
 * behaviours/bindings, custom properties and negative lengths (no pulling
 * content over other content with negative margins or offsets).
 */
export function filterStyle(style: string, profile: StyleProfile = 'email'): string {
  if (typeof style !== 'string' || style.length === 0 || style.length > MAX_STYLE_LENGTH) return '';
  if (/[\\<>@]/.test(style)) return '';
  const lower = style.toLowerCase();
  // Defence in depth: these never occur in a legitimate allowlisted declaration.
  if (/url\s*\(|expression\s*\(|javascript:|image-set|-moz-binding/.test(lower)) return '';
  // Bound parenthesis nesting before handing the text to a recursive parser.
  let depth = 0;
  for (const ch of style) {
    if (ch === '(') depth += 1;
    if (ch === ')') depth -= 1;
    if (depth > 2) return '';
  }

  const allowed = profile === 'compose' ? COMPOSE_PROPERTIES : EMAIL_PROPERTIES;
  let ast: CssNode;
  try {
    ast = parse(style, {
      context: 'declarationList',
      parseValue: true,
      parseCustomProperty: false,
      onParseError: () => undefined,
    });
  } catch {
    return '';
  }
  if (ast.type !== 'DeclarationList') return '';

  const out: string[] = [];
  const seen = new Set<string>();
  ast.children.forEach((node) => {
    if (node.type !== 'Declaration' || out.length >= MAX_DECLARATIONS) return;
    const decl: Declaration = node;
    const property = decl.property.toLowerCase();
    if (!/^[a-z][a-z-]*$/.test(property) || !allowed.has(property)) return;
    if (!valueIsSafe(property, decl.value)) return;
    let value: string;
    try {
      value = generate(decl.value).trim();
    } catch {
      return;
    }
    if (value.length === 0 || value.length > 512 || /[\\<>@;{}]|url\s*\(/i.test(value)) return;
    // Later declarations win in CSS; keep only the last one per property.
    if (seen.has(property)) {
      const index = out.findIndex((d) => d.startsWith(`${property}:`));
      if (index >= 0) out.splice(index, 1);
    }
    seen.add(property);
    out.push(`${property}:${value}`);
  });
  return out.join(';');
}
