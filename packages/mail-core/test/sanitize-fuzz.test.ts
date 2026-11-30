/**
 * Property-style fuzzing of the sanitizer: a seeded generator mutates and
 * recombines the hostile corpus; every output must satisfy the safety oracle,
 * be idempotent and be produced within a time budget.
 */
import { describe, expect, it } from 'vitest';
import { sanitizeComposeHtml, sanitizeEmailHtml } from '../src';
import { HOSTILE_FIXTURES } from './fixtures/hostile-html';
import { findViolations, isParseStable } from './helpers/html-invariants';
import { int, mulberry32, pick } from './helpers/random';

const TOKENS = [
  '<',
  '>',
  '"',
  "'",
  '`',
  '=',
  '/',
  '</',
  '/>',
  '<!--',
  '-->',
  '--!>',
  '<![CDATA[',
  ']]>',
  '<?',
  '?>',
  'javascript:',
  'JaVaScRiPt:',
  'java\tscript:',
  '&#x6A;',
  '&#106',
  '&colon;',
  '&lt;',
  '&gt;',
  '&amp;',
  '&quot;',
  String.fromCharCode(0),
  '\n',
  '\r',
  '\t',
  '\u2028',
  '\u202e',
  '\ufeff',
  ' ',
  'url(',
  'u\\72l(',
  'expression(',
  '@import ',
  'position:fixed;',
  'z-index:9;',
  'style=',
  ' onerror=alert(1) ',
  ' onload=',
  ' href=',
  ' src=',
  ' srcset=',
  ' background=',
  ' xlink:href=',
  ' formaction=',
  '<svg>',
  '</svg>',
  '<math>',
  '</math>',
  '<mtext>',
  '<mglyph>',
  '<style>',
  '</style>',
  '<script>',
  '</script>',
  '<noscript>',
  '</noscript>',
  '<template>',
  '<table>',
  '<tr>',
  '<td>',
  '</table>',
  '<a href="https://example.com/">',
  '</a>',
  '<img src=x>',
  '<p>',
  '</p>',
  '<div>',
  '</div>',
  '<select>',
  '<textarea>',
  '<iframe>',
  '<object>',
  '<form>',
  '<base href=//evil.test>',
  'cid:',
  'data:image/png;base64,iVBORw0KGgo=',
  'https://tracker.test/p.gif',
  '//tracker.test/',
  '<blockquote>',
  '</blockquote>',
  'class="gmail_quote"',
  '<xmp>',
  '<plaintext>',
];

function mutate(random: () => number, input: string): string {
  let s = input;
  const steps = 1 + int(random, 6);
  for (let i = 0; i < steps; i += 1) {
    const at = int(random, s.length + 1);
    switch (int(random, 7)) {
      case 0:
        s = s.slice(0, at) + pick(random, TOKENS) + s.slice(at);
        break;
      case 1: {
        const len = int(random, 12);
        s = s.slice(0, at) + s.slice(at + len);
        break;
      }
      case 2: {
        const len = int(random, 40);
        s = s.slice(0, at) + s.slice(at, at + len).repeat(1 + int(random, 4)) + s.slice(at);
        break;
      }
      case 3: {
        const other = pick(random, HOSTILE_FIXTURES).html;
        const from = int(random, other.length);
        s = s.slice(0, at) + other.slice(from, from + int(random, 120)) + s.slice(at);
        break;
      }
      case 4: {
        const len = int(random, 20);
        const seg = s.slice(at, at + len);
        const flipped = [...seg]
          .map((c) => (random() < 0.5 ? c.toUpperCase() : c.toLowerCase()))
          .join('');
        s = s.slice(0, at) + flipped + s.slice(at + len);
        break;
      }
      case 5:
        s = s.slice(0, at) + String.fromCharCode(int(random, 0x80)) + s.slice(at);
        break;
      default:
        s = s.slice(0, at) + pick(random, TOKENS) + pick(random, TOKENS) + s.slice(at);
    }
  }
  return s.length > 20_000 ? s.slice(0, 20_000) : s;
}

describe('sanitizer fuzz (seeded)', () => {
  const SEED = 0x5eed_2026;
  const ITERATIONS = 600;

  it(`keeps invariants for ${ITERATIONS} mutated inputs`, () => {
    const random = mulberry32(SEED);
    const started = performance.now();
    for (let i = 0; i < ITERATIONS; i += 1) {
      const base = pick(random, HOSTILE_FIXTURES).html.slice(0, 5_000);
      const input = mutate(random, base);
      const allowRemote = random() < 0.3;
      const t0 = performance.now();
      const out = sanitizeEmailHtml(input, {
        allowRemoteImages: allowRemote,
        inlineImages: new Map(),
      });
      const elapsed = performance.now() - t0;
      const context = `iteration ${i} (seed ${SEED})`;
      expect(elapsed, context).toBeLessThan(2_000);
      expect(findViolations(out.html, { allowRemoteHttpsImages: allowRemote }), context).toEqual(
        [],
      );
      expect(isParseStable(out.html), context).toBe(true);
      const again = sanitizeEmailHtml(out.html, {
        allowRemoteImages: allowRemote,
        inlineImages: new Map(),
      });
      expect(again.html, context).toBe(out.html);
      if (i % 4 === 0) {
        const compose = sanitizeComposeHtml(input);
        expect(findViolations(compose), context).toEqual([]);
        expect(sanitizeComposeHtml(compose), context).toBe(compose);
      }
    }
    expect(performance.now() - started).toBeLessThan(120_000);
  }, 180_000);

  it('terminates quickly on pathological generated markup', () => {
    const random = mulberry32(SEED + 1);
    const tags = ['div', 'b', 'i', 'a', 'table', 'td', 'p', 'font', 'span', 'blockquote'];
    for (let i = 0; i < 10; i += 1) {
      let html = '';
      while (html.length < 400_000) {
        const tag = pick(random, tags);
        html += random() < 0.8 ? `<${tag} style="color:red">` : `</${pick(random, tags)}>`;
      }
      const t0 = performance.now();
      const out = sanitizeEmailHtml(html, { allowRemoteImages: false, inlineImages: new Map() });
      expect(performance.now() - t0).toBeLessThan(10_000);
      expect(findViolations(out.html)).toEqual([]);
    }
  }, 180_000);
});
