import { describe, expect, it } from 'vitest';
import {
  type LinkResolver,
  parseBlocks,
  parseInline,
  parseTables,
  plainText,
  repoLinkResolver,
  section,
  splitRow,
} from '../src/data/markdown';
import { SiteDataError, loadIdentity } from '../src/data/repo';

const keep: LinkResolver = (href) => `resolved:${href}`;

describe('inline Markdown', () => {
  it('parses code, emphasis, links and autolinks into a tree', () => {
    expect(parseInline('a `b|c` **d [e](f.md)** _g_ <https://example.com/x>', keep)).toEqual([
      { t: 'text', v: 'a ' },
      { t: 'code', v: 'b|c' },
      { t: 'text', v: ' ' },
      {
        t: 'strong',
        c: [
          { t: 'text', v: 'd ' },
          { t: 'link', href: 'resolved:f.md', c: [{ t: 'text', v: 'e' }] },
        ],
      },
      { t: 'text', v: ' ' },
      { t: 'em', c: [{ t: 'text', v: 'g' }] },
      { t: 'text', v: ' ' },
      { t: 'link', href: 'https://example.com/x', c: [{ t: 'text', v: 'https://example.com/x' }] },
    ]);
  });

  it('keeps HTML as text (the renderer escapes it)', () => {
    expect(plainText(parseInline('<script>x</script> & <b>', keep))).toBe(
      '<script>x</script> & <b>',
    );
  });

  it('does not treat snake_case as emphasis', () => {
    expect(parseInline('access.trusted_proxies and a_b_c', keep)).toEqual([
      { t: 'text', v: 'access.trusted_proxies and a_b_c' },
    ]);
  });

  it('resolves repository links to GitHub and refuses other schemes', () => {
    const identity = loadIdentity();
    const resolve = repoLinkResolver(identity, 'docs/providers/README.md');
    expect(resolve('gmail.md')).toBe(`${identity.repositoryUrl}/blob/main/docs/providers/gmail.md`);
    expect(resolve('../getting-started/demo-mode.md')).toBe(
      `${identity.repositoryUrl}/blob/main/docs/getting-started/demo-mode.md`,
    );
    expect(resolve('../architecture/adr')).toBe(
      `${identity.repositoryUrl}/tree/main/docs/architecture/adr`,
    );
    expect(resolve('https://example.org/a')).toBe('https://example.org/a');
    expect(() => resolve('missing-file.md')).toThrow(SiteDataError);
    expect(() => resolve('javascript:alert(1)')).toThrow(SiteDataError);
    expect(() => resolve('http://example.org/')).toThrow(SiteDataError);
    expect(() => resolve('../../../outside.md')).toThrow(SiteDataError);
  });
});

describe('tables and sections', () => {
  it('splits rows on pipes outside code spans and escapes', () => {
    expect(splitRow('| a | `b | c` | d \\| e |')).toEqual(['a', '`b | c`', 'd \\| e']);
  });

  it('reads every table and rejects ragged rows', () => {
    const md = 'x\n\n| A | B |\n| --- | --- |\n| 1 | 2 |\n\ntext\n\n| C |\n| :-: |\n| 3 |\n';
    expect(parseTables(md)).toEqual([
      { headers: ['A', 'B'], rows: [['1', '2']] },
      { headers: ['C'], rows: [['3']] },
    ]);
    expect(() => parseTables('| A | B |\n| --- | --- |\n| 1 |\n')).toThrow(SiteDataError);
  });

  it('cuts a section at the next heading of the same level, ignoring code fences', () => {
    const md = '# T\n## One\na\n```\n## not a heading\n```\n### Sub\nb\n## Two\nc\n';
    expect(section(md, 'One')).toBe('a\n```\n## not a heading\n```\n### Sub\nb');
    expect(section(md, /^Tw/)).toBe('c\n');
    expect(() => section(md, 'Three')).toThrow(SiteDataError);
  });

  it('joins list continuation lines and separates paragraphs', () => {
    const blocks = parseBlocks(
      '- one\n  more\n\n- two\n\nA paragraph\non two lines.\n- three\n',
      keep,
    );
    expect(
      blocks.map((b) =>
        b.kind === 'p' ? ['p', plainText(b.text)] : ['list', b.items.map(plainText)],
      ),
    ).toEqual([
      ['list', ['one more', 'two']],
      ['p', 'A paragraph on two lines.'],
      ['list', ['three']],
    ]);
  });
});
