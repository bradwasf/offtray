import { describe, expect, it } from 'vitest';
import {
  filterStyle,
  quoteForReply,
  sanitizeComposeHtml,
  sanitizeEmailHtml,
  sanitizeLinkHref,
  type InlineImage,
  type SanitizeEmailOptions,
} from '../src';
import { HOSTILE_FIXTURES } from './fixtures/hostile-html';
import {
  countElements,
  elementsWithAttribute,
  findViolations,
  isParseStable,
  textOf,
} from './helpers/html-invariants';

const PNG = new Uint8Array([
  0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, 73, 72, 68, 82,
]);
const GIF = new Uint8Array([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 1, 0, 1, 0]);
const SVG = new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"/>');

const BLOCKED: SanitizeEmailOptions = { allowRemoteImages: false, inlineImages: new Map() };

function sanitize(html: string, options: Partial<SanitizeEmailOptions> = {}) {
  return sanitizeEmailHtml(html, { ...BLOCKED, ...options });
}

describe('sanitizeEmailHtml: hostile corpus', () => {
  for (const fixture of HOSTILE_FIXTURES) {
    it(`neutralizes: ${fixture.name}`, () => {
      const started = performance.now();
      const result = sanitize(fixture.html);
      expect(performance.now() - started).toBeLessThan(5_000);
      expect(findViolations(result.html)).toEqual([]);
      expect(result.degradedToText).toBe(false);
      expect(isParseStable(result.html)).toBe(true);
      // Idempotent: sanitizing the output again changes nothing.
      expect(sanitize(result.html).html).toBe(result.html);
      const text = textOf(result.html);
      for (const keep of fixture.keepsText ?? []) expect(text).toContain(keep);
      for (const drop of fixture.dropsText ?? []) expect(text).not.toContain(drop);
      if (fixture.blockedRemote !== undefined) {
        expect(result.blockedRemoteImages).toBe(fixture.blockedRemote);
      }
    });
  }

  it('also neutralizes the whole corpus when remote images are allowed', () => {
    for (const fixture of HOSTILE_FIXTURES) {
      const result = sanitize(fixture.html, { allowRemoteImages: true });
      expect(findViolations(result.html, { allowRemoteHttpsImages: true }), fixture.name).toEqual(
        [],
      );
      expect(sanitize(result.html, { allowRemoteImages: true }).html, fixture.name).toBe(
        result.html,
      );
    }
  });

  it('never leaves a URL-bearing construct other than a vetted href or img src', () => {
    const all = HOSTILE_FIXTURES.map((f) => f.html).join('\n');
    const result = sanitize(all);
    expect(findViolations(result.html)).toEqual([]);
    expect(result.html).not.toMatch(/javascript:|vbscript:|url\(|@import|srcset|background=/i);
  });
});

describe('sanitizeEmailHtml: links', () => {
  it('keeps http, https and mailto links, normalized, with rel and without target', () => {
    const r = sanitize(
      '<a href=" HTTPS://Example.COM/a b?q=1#f " target="_blank">a</a><a href="mailto:ann@example.com?subject=Hi">m</a><a href="http://example.org">h</a>',
    );
    const anchors = elementsWithAttribute(r.html, 'href');
    const hrefs = anchors.map((a) => a.attrs.find((x) => x.name === 'href')!.value).sort();
    expect(hrefs).toEqual([
      'http://example.org/',
      'https://example.com/a%20b?q=1#f',
      'mailto:ann@example.com?subject=Hi',
    ]);
    for (const a of anchors) {
      expect(a.attrs.find((x) => x.name === 'rel')?.value).toBe('noopener noreferrer nofollow');
      expect(a.attrs.some((x) => x.name === 'target')).toBe(false);
    }
  });

  it('keeps embedded credentials visible rather than hiding them', () => {
    expect(sanitizeLinkHref('https://user:pass@example.com/')).toBe(
      'https://user:pass@example.com/',
    );
  });

  it('rejects control characters, relative URLs and other schemes', () => {
    for (const bad of [
      'java\nscript:alert(1)',
      'https://exa\tmple.com/',
      '/relative',
      '//example.com/x',
      'ftp://example.com/',
      'data:text/html,x',
      'mailto:',
      'https://',
      `https://example.com/${'a'.repeat(5000)}`,
    ]) {
      expect(sanitizeLinkHref(bad), bad).toBeNull();
    }
  });

  it('keeps the link text when dropping a dangerous href', () => {
    const r = sanitize('<a href="javascript:alert(1)">Click me</a>');
    expect(textOf(r.html)).toBe('Click me');
    expect(elementsWithAttribute(r.html, 'href')).toHaveLength(0);
  });
});

describe('sanitizeEmailHtml: images', () => {
  const inline = (entries: Array<[string, InlineImage]>): Map<string, InlineImage> =>
    new Map(entries);

  it('replaces cid: sources with data: URIs from validated inline rasters', () => {
    const r = sanitize('<img src="cid:logo@example.com" alt="Logo" width="120" height="40">', {
      inlineImages: inline([['<logo@example.com>', { mimeType: 'image/png', content: PNG }]]),
    });
    const img = elementsWithAttribute(r.html, 'src')[0]!;
    const src = img.attrs.find((a) => a.name === 'src')!.value;
    expect(src.startsWith('data:image/png;base64,')).toBe(true);
    expect(Buffer.from(src.split(',')[1]!, 'base64')).toEqual(Buffer.from(PNG));
    expect(img.attrs.map((a) => a.name).sort()).toEqual(['alt', 'height', 'src', 'width']);
    expect(findViolations(r.html)).toEqual([]);
    const again = sanitize(r.html, {
      inlineImages: inline([['<logo@example.com>', { mimeType: 'image/png', content: PNG }]]),
    });
    expect(again.html).toBe(r.html);
  });

  it('matches content ids case-insensitively and percent-decoded', () => {
    const r = sanitize('<img src="cid:Part1%40Example.com">', {
      inlineImages: inline([['part1@example.com', { mimeType: 'image/gif', content: GIF }]]),
    });
    expect(r.html).toContain('data:image/gif;base64,');
  });

  it('drops inline parts that are not inert rasters or whose bytes do not match the declared type', () => {
    const r = sanitize('<img src="cid:a@x.test"><img src="cid:b@x.test"><img src="cid:c@x.test">', {
      inlineImages: inline([
        ['a@x.test', { mimeType: 'image/svg+xml', content: SVG }],
        ['b@x.test', { mimeType: 'image/png', content: GIF }],
        ['c@x.test', { mimeType: 'image/png', content: SVG }],
      ]),
    });
    expect(r.html).not.toContain('src=');
    expect(countElements(r.html, 'img')).toBe(3);
  });

  it('drops inline images above the size cap', () => {
    const big = new Uint8Array(4096);
    big.set(PNG);
    const r = sanitize('<img src="cid:big@x.test">', {
      inlineImages: inline([['big@x.test', { mimeType: 'image/png', content: big }]]),
      limits: { maxInlineImageBytes: 1024 },
    });
    expect(r.html).not.toContain('src=');
  });

  it('never fetches unknown cids and never keeps remote sources when blocked', () => {
    const r = sanitize(
      '<img src="cid:unknown@x.test"><img src="https://img.example.com/a.png"><img src="http://img.example.com/b.png">',
    );
    expect(r.html).not.toContain('src=');
    expect(r.blockedRemoteImages).toBe(2);
    expect(elementsWithAttribute(r.html, 'data-shm-blocked')).toHaveLength(2);
  });

  it('keeps only https sources when remote images are allowed', () => {
    const r = sanitize(
      '<img src="https://img.example.com/a.png"><img src="http://img.example.com/b.png"><img src="https://u:p@img.example.com/c.png">',
      {
        allowRemoteImages: true,
      },
    );
    const srcs = elementsWithAttribute(r.html, 'src').map(
      (e) => e.attrs.find((a) => a.name === 'src')!.value,
    );
    expect(srcs).toEqual(['https://img.example.com/a.png']);
    expect(r.blockedRemoteImages).toBe(2);
  });

  it('accepts a validated raster data: URI so the output stays idempotent', () => {
    const b64 = Buffer.from(PNG).toString('base64');
    const r = sanitize(`<img src="data:image/png;base64,${b64}">`);
    expect(r.html).toContain(`data:image/png;base64,${b64}`);
  });

  it('caps the total size of embedded images', () => {
    const img = new Uint8Array(600);
    img.set(PNG);
    const r = sanitize('<img src="cid:a@x.test"><img src="cid:a@x.test"><img src="cid:a@x.test">', {
      inlineImages: inline([['a@x.test', { mimeType: 'image/png', content: img }]]),
      limits: { maxInlineImagesTotalBytes: 1300 },
    });
    expect((r.html.match(/data:image\/png/g) ?? []).length).toBe(2);
  });
});

describe('sanitizeEmailHtml: CSS', () => {
  it('keeps allowlisted layout and text properties', () => {
    expect(
      filterStyle(
        'color: #333; font-size: 14px; padding: 0 8px; text-align: center; border: 1px solid rgb(200, 200, 200)',
      ),
    ).toBe(
      'color:#333;font-size:14px;padding:0 8px;text-align:center;border:1px solid rgb(200,200,200)',
    );
    expect(filterStyle("font-family: 'Helvetica Neue', Arial, sans-serif")).toBe(
      'font-family:"Helvetica Neue",Arial,sans-serif',
    );
  });

  it('drops positioning, overlay and stacking properties', () => {
    expect(filterStyle('position:fixed;top:0;left:0;z-index:9999;color:red')).toBe('color:red');
    expect(filterStyle('position:absolute;color:red')).toBe('color:red');
    expect(filterStyle('transform:scale(9);opacity:0;color:red')).toBe('color:red');
  });

  it('drops negative offsets', () => {
    expect(filterStyle('margin:-20px 0;margin-top:-9999px;text-indent:-9999px;color:red')).toBe(
      'color:red',
    );
  });

  it('rejects the whole attribute for url(), escapes, expression and @-rules', () => {
    for (const bad of [
      'color:red;background:url(https://tracker.test/x)',
      'color:red;background:u\\72l(x)',
      'color:red;width:expression(alert(1))',
      'color:red;@import "x"',
      'color:red;-moz-binding:url(x)',
    ]) {
      expect(filterStyle(bad), bad).toBe('');
    }
  });

  it('restricts keyword properties to known values', () => {
    expect(filterStyle('display:block;float:left;overflow:hidden')).toBe(
      'display:block;float:left;overflow:hidden',
    );
    expect(filterStyle('display:-webkit-box;float:inherit-evil')).toBe('');
  });

  it('is idempotent', () => {
    for (const style of [
      'color:RED;  FONT-WEIGHT : bold ;',
      'border:1px solid #ccc;border-radius:4px',
      'font:12px/1.5 Arial,sans-serif',
    ]) {
      const once = filterStyle(style);
      expect(filterStyle(once)).toBe(once);
    }
  });

  it('drops <style> blocks entirely', () => {
    const r = sanitize('<style>p{color:red}</style><p>x</p>');
    expect(r.html).toBe('<p>x</p>');
  });
});

describe('sanitizeEmailHtml: quoted history', () => {
  it('marks blockquotes and client quote containers', () => {
    const r = sanitize(
      '<p>New</p><div class="gmail_quote">On Mon, Ann wrote:<blockquote>Old</blockquote></div>',
    );
    expect(r.hasQuotedHistory).toBe(true);
    const marked = elementsWithAttribute(r.html, 'data-shm-quote').map((e) => e.tagName);
    expect(marked).toContain('div');
    expect(marked).toContain('blockquote');
  });

  it('marks an attribution line followed by a blockquote', () => {
    const r = sanitize(
      '<p>Reply</p><div>On Tue, 6 Jan 2026 at 10:00, Ann &lt;ann@example.com&gt; wrote:</div><blockquote>Old</blockquote>',
    );
    const marked = elementsWithAttribute(r.html, 'data-shm-quote');
    expect(marked.map((e) => e.tagName)).toEqual(expect.arrayContaining(['div', 'blockquote']));
  });

  it('marks Outlook reply headers and everything after them', () => {
    const r = sanitize(
      '<div>New</div><div id="divRplyFwdMsg"><b>From:</b> Bob</div><div>old 1</div><p>old 2</p>',
    );
    expect(elementsWithAttribute(r.html, 'data-shm-quote')).toHaveLength(3);
  });

  it('reports no quoted history for a plain message', () => {
    expect(sanitize('<p>Just text</p>').hasQuotedHistory).toBe(false);
  });
});

describe('sanitizeEmailHtml: limits and termination', () => {
  it('bounds output size and stays safe', () => {
    const html = '<p>' + 'word '.repeat(400_000) + '</p>';
    const r = sanitize(html, { maxOutputBytes: 100_000 });
    expect(Buffer.byteLength(r.html)).toBeLessThanOrEqual(100_000);
    expect(r.truncated).toBe(true);
    expect(findViolations(r.html)).toEqual([]);
  });

  it('drops embedded images first when the output is too large', () => {
    const img = new Uint8Array(30_000);
    img.set(PNG);
    const r = sanitize('<p>keep</p><img src="cid:a@x.test">', {
      inlineImages: new Map([['a@x.test', { mimeType: 'image/png', content: img }]]),
      maxOutputBytes: 10_000,
    });
    expect(r.html).toContain('keep');
    expect(r.html).not.toContain('data:');
    expect(r.truncated).toBe(true);
  });

  it('truncates oversized input and still terminates quickly', () => {
    const started = performance.now();
    const r = sanitize('<div>'.repeat(300_000), { limits: { maxInputChars: 500_000 } });
    expect(performance.now() - started).toBeLessThan(5_000);
    expect(r.truncated).toBe(true);
    expect(findViolations(r.html)).toEqual([]);
  });

  it('flattens nesting beyond the depth limit but keeps the text', () => {
    const r = sanitize(`${'<div>'.repeat(300)}deep text${'</div>'.repeat(300)}`, {
      limits: { maxDepth: 32 },
    });
    expect(textOf(r.html)).toContain('deep text');
    expect(r.truncated).toBe(true);
  });

  it('caps the element count', () => {
    const r = sanitize('<span>x</span>'.repeat(5_000), { limits: { maxElements: 1_000 } });
    expect(countElements(r.html, 'span')).toBeLessThanOrEqual(1_000);
    expect(r.truncated).toBe(true);
  });

  it('handles empty and non-string input', () => {
    expect(sanitize('').html).toBe('');
    expect(sanitizeEmailHtml(undefined as unknown as string, BLOCKED).html).toBe('');
  });
});

describe('sanitizeComposeHtml', () => {
  it('keeps basic formatting, links, lists and blockquote', () => {
    const out = sanitizeComposeHtml(
      '<p><b>Bold</b> <i>it</i> <a href="https://example.com/">link</a></p><ul><li>one</li></ul><blockquote>q</blockquote>',
    );
    expect(out).toBe(
      '<p><b>Bold</b> <i>it</i> <a href="https://example.com/" rel="noopener noreferrer nofollow">link</a></p><ul><li>one</li></ul><blockquote>q</blockquote>',
    );
  });

  it('removes images, tables, client attributes and layout styles', () => {
    const out = sanitizeComposeHtml(
      '<img src="https://img.example.com/a.png"><table><tr><td style="position:fixed;color:red">c</td></tr></table><div data-shm-quote="1" class="x" style="margin:4px;color:blue">d</div>',
    );
    expect(out).not.toContain('<img');
    expect(out).not.toContain('<table');
    expect(out).not.toContain('data-shm');
    expect(out).not.toContain('class=');
    expect(out).toContain('style="color:blue"');
    expect(findViolations(out)).toEqual([]);
  });

  it('neutralizes the hostile corpus and is idempotent', () => {
    for (const fixture of HOSTILE_FIXTURES) {
      const out = sanitizeComposeHtml(fixture.html);
      expect(findViolations(out), fixture.name).toEqual([]);
      expect(out, fixture.name).not.toContain('<img');
      expect(sanitizeComposeHtml(out), fixture.name).toBe(out);
    }
  });
});

describe('quoteForReply', () => {
  const source = {
    from: { name: 'Ann <script>', address: 'ann@example.com' },
    date: Date.UTC(2026, 0, 6, 9, 30),
    subject: 'Plans',
    to: [{ name: null, address: 'owner@example.org' }],
    cc: [],
    text: 'Line one\nLine two',
    html: '<p>Line <b>one</b><img src="https://tracker.test/q.png"><img src="cid:x@x.test"></p><script>alert(1)</script>',
  };

  it('quotes text with an attribution and > prefixes', () => {
    const q = quoteForReply(source, { kind: 'reply', timezone: 'Europe/Berlin' });
    // ICU versions differ on the space before AM (U+0020 or U+202F).
    expect(q.text.replace(/\u202f/g, ' ')).toBe(
      'On Jan 6, 2026, 10:30 AM, Ann <script> <ann@example.com> wrote:\n> Line one\n> Line two',
    );
  });

  it('produces safe quoted HTML without images', () => {
    const q = quoteForReply(source, { kind: 'reply', timezone: 'UTC' });
    expect(findViolations(q.html)).toEqual([]);
    expect(q.html).not.toContain('<img');
    expect(q.html).not.toContain('tracker');
    expect(q.html).toContain('<blockquote>');
    expect(q.html).toContain('Ann &lt;script&gt;');
    expect(sanitizeComposeHtml(q.html)).toBe(q.html);
  });

  it('builds a forward header block', () => {
    const q = quoteForReply(source, { kind: 'forward', timezone: 'UTC' });
    expect(
      q.text.startsWith(
        '---------- Forwarded message ---------\nFrom: Ann <script> <ann@example.com>\nDate: ',
      ),
    ).toBe(true);
    expect(q.text).toContain('Subject: Plans\nTo: owner@example.org');
    expect(findViolations(q.html)).toEqual([]);
  });
});
