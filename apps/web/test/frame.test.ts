import { describe, expect, it } from 'vitest';
import {
  buildFrameDocument,
  containsQuotes,
  frameCsp,
  hasExplicitColors,
  linkIndexFromHash,
  paperTheme,
  prepareMailHtml,
} from '../src/features/reader/frameDocument';

const theme = paperTheme('system-ui');

describe('mail frame document', () => {
  it('puts the CSP meta first and allows remote images only on request', () => {
    const doc = buildFrameDocument({
      mail: prepareMailHtml('<p>Hi</p>', 'n1'),
      remoteImages: false,
      theme,
    });
    expect(
      doc.startsWith(
        `<!doctype html><html><head><meta http-equiv="Content-Security-Policy" content="${frameCsp(false)}">`,
      ),
    ).toBe(true);
    expect(frameCsp(false)).toBe(
      "default-src 'none'; img-src data:; style-src 'unsafe-inline'; font-src 'none'; form-action 'none'; base-uri 'none'",
    );
    expect(frameCsp(true)).toContain('img-src data: https:;');
  });

  it('rewrites every link to an inert same-document fragment and keeps the real destination', () => {
    const mail = prepareMailHtml(
      '<a href="https://example.com/a" target="_top" ping="https://t.example/p">A</a><svg><a href="javascript:alert(1)"><text>B</text></a></svg><area href="mailto:x@example.com">',
      'abc',
    );
    expect(mail.links).toEqual([
      'https://example.com/a',
      'javascript:alert(1)',
      'mailto:x@example.com',
    ]);
    expect(mail.body).toContain('href="about:srcdoc#offtray-abc-0"');
    expect(mail.body).not.toContain('target=');
    expect(mail.body).not.toContain('ping=');
    expect(mail.body).not.toContain('javascript:');
    expect(mail.body).toContain('id="offtray-abc-0"');
    expect(mail.body).toContain('title="https://example.com/a"');
    expect(linkIndexFromHash('#offtray-abc-2', 'abc')).toBe(2);
    expect(linkIndexFromHash('#offtray-xyz-2', 'abc')).toBeNull();
    expect(linkIndexFromHash('#offtray-abc-idle', 'abc')).toBeNull();
  });

  it('keeps the message head (styles) after our own head', () => {
    const mail = prepareMailHtml(
      '<html><head><style>p{color:red}</style></head><body bgcolor="#eee"><p>x</p></body></html>',
      'n',
    );
    const doc = buildFrameDocument({ mail, remoteImages: false, theme });
    expect(doc.indexOf('Content-Security-Policy')).toBeLessThan(doc.indexOf('p{color:red}'));
    expect(doc).toContain('<body bgcolor="#eee">');
  });

  it('chooses the paper surface only for mail with its own colours', () => {
    expect(hasExplicitColors('<p style="color: #333">x</p>')).toBe(true);
    expect(hasExplicitColors('<table bgcolor="#fff">')).toBe(true);
    expect(hasExplicitColors('<font color="red">x</font>')).toBe(true);
    expect(hasExplicitColors('<div style="background-color:#fafafa">')).toBe(true);
    expect(hasExplicitColors('<p>Plain <b>html</b></p>')).toBe(false);
    expect(hasExplicitColors('<p style="border-color:#ccc;margin:0">x</p>')).toBe(false);
  });

  it('detects server-marked quotes', () => {
    expect(containsQuotes('<blockquote data-offtray-quote="1">old</blockquote>')).toBe(true);
    expect(containsQuotes('<blockquote>old</blockquote>')).toBe(false);
  });
});
