import { describe, expect, it } from 'vitest';
import {
  classifyAttachment,
  extractProviderMessage,
  htmlToText,
  MailParseError,
  makeSnippet,
  normalizeMessageId,
  parseMessage,
  parseMessageIdList,
  sanitizeEmailHtml,
  sanitizeFilename,
} from '../src';
import { int, mulberry32 } from './helpers/random';
import { BASE_HEADERS, bytes, crlf, PNG_BYTES, simpleMessage, utf8 } from './helpers/raw';

const b64 = (data: Uint8Array | string): string =>
  Buffer.from(typeof data === 'string' ? Buffer.from(data, 'utf8') : data).toString('base64');

async function expectParseError(raw: Uint8Array, code: string, limits = {}): Promise<void> {
  await expect(parseMessage(raw, { limits })).rejects.toSatisfy(
    (e: unknown) => e instanceof MailParseError && e.code === code,
  );
}

describe('parseMessage: structure', () => {
  it('parses multipart/alternative with text and HTML', async () => {
    const raw = utf8(
      crlf([
        ...BASE_HEADERS,
        'Content-Type: multipart/alternative; boundary="b1"',
        '',
        '--b1',
        'Content-Type: text/plain; charset=utf-8',
        '',
        'Plain body',
        '--b1',
        'Content-Type: text/html; charset=utf-8',
        '',
        '<p>HTML <b>body</b></p>',
        '--b1--',
        '',
      ]),
    );
    const m = await parseMessage(raw);
    expect(m.text?.trim()).toBe('Plain body');
    expect(m.html).toContain('<b>body</b>');
    expect(m.textFromHtml).toBe(false);
    expect(m.attachments).toEqual([]);
    expect(m.headers.subject).toBe('Hello');
    expect(m.headers.from).toEqual([{ name: 'Ann Example', address: 'ann@example.com' }]);
    expect(m.headers.date).toBe(Date.UTC(2026, 0, 6, 9, 0, 0));
    expect(m.sizeBytes).toBe(raw.byteLength);
  });

  it('parses multipart/related with an inline cid image that the sanitizer can embed', async () => {
    const raw = utf8(
      crlf([
        ...BASE_HEADERS,
        'Content-Type: multipart/related; boundary="rel"',
        '',
        '--rel',
        'Content-Type: text/html; charset=utf-8',
        '',
        '<p>Logo: <img src="cid:logo@example.com" alt="logo"></p>',
        '--rel',
        'Content-Type: image/png',
        'Content-Transfer-Encoding: base64',
        'Content-ID: <logo@example.com>',
        'Content-Disposition: inline; filename="logo.png"',
        '',
        b64(PNG_BYTES),
        '--rel--',
        '',
      ]),
    );
    const m = await parseMessage(raw);
    expect(m.attachments).toHaveLength(1);
    const att = m.attachments[0]!;
    expect(att).toMatchObject({
      partRef: 'p0',
      filename: 'logo.png',
      mimeType: 'image/png',
      contentId: 'logo@example.com',
      inline: true,
      preview: 'image',
      sizeBytes: PNG_BYTES.byteLength,
    });
    expect(m.text).toContain('Logo:');
    expect(m.textFromHtml).toBe(true);
    const inlineImages = new Map(
      m.attachments.filter((a) => a.contentId).map((a) => [a.contentId!, a]),
    );
    const safe = sanitizeEmailHtml(m.html!, { allowRemoteImages: false, inlineImages });
    expect(safe.html).toContain('src="data:image/png;base64,');
  });

  it('decodes RFC 2047 encoded words in subject and names', async () => {
    const raw = utf8(
      crlf([
        'From: =?utf-8?q?J=C3=BCrgen_M=C3=BCller?= <jm@example.com>',
        'To: =?iso-8859-1?q?Fran=E7oise?= <fr@example.org>, "Plain" <p@example.org>',
        'Subject: =?utf-8?b?w4RwZmVsIHVuZCBCaXJuZW4g8J+NjQ==?=',
        'Message-ID: <rfc2047@example.com>',
        'Content-Type: text/plain; charset=utf-8',
        '',
        'x',
      ]),
    );
    const m = await parseMessage(raw);
    expect(m.headers.subject).toBe('\u00c4pfel und Birnen \u{1f34d}');
    expect(m.headers.from[0]).toEqual({
      name: 'J\u00fcrgen M\u00fcller',
      address: 'jm@example.com',
    });
    expect(m.headers.to.map((a) => a.name)).toEqual(['Fran\u00e7oise', 'Plain']);
  });

  it('decodes RFC 2231 filenames with continuations and sanitizes them', async () => {
    const raw = utf8(
      crlf([
        ...BASE_HEADERS,
        'Content-Type: multipart/mixed; boundary="mx"',
        '',
        '--mx',
        'Content-Type: text/plain; charset=utf-8',
        '',
        'See attached.',
        '--mx',
        'Content-Type: application/pdf',
        'Content-Transfer-Encoding: base64',
        "Content-Disposition: attachment; filename*0*=utf-8''R%C3%A9sum%C3%A9%20;",
        ' filename*1*=%E2%80%AE..%2F..%2Fevil%2Epdf',
        '',
        b64('%PDF-1.7\n%synthetic\n'),
        '--mx--',
        '',
      ]),
    );
    const m = await parseMessage(raw);
    const att = m.attachments[0]!;
    expect(att.originalFilename).toBe('R\u00e9sum\u00e9 \u202e../../evil.pdf');
    expect(att.filename).toBe('R\u00e9sum\u00e9 .._.._evil.pdf');
    expect(att.preview).toBe('pdf');
    expect(att.inline).toBe(false);
  });

  it('decodes non-UTF-8 charsets', async () => {
    const latin1 = bytes(
      crlf([...BASE_HEADERS, 'Content-Type: text/plain; charset=iso-8859-1', '', '']),
      'Gr\u00fc\u00dfe aus K\u00f6ln',
    );
    expect((await parseMessage(latin1)).text).toContain('Gr\u00fc\u00dfe aus K\u00f6ln');

    const koi8 = bytes(
      crlf([...BASE_HEADERS, 'Content-Type: text/plain; charset=koi8-r', '', '']),
      new Uint8Array([0xf0, 0xd2, 0xc9, 0xd7, 0xc5, 0xd4]),
    );
    expect((await parseMessage(koi8)).text).toContain('\u041f\u0440\u0438\u0432\u0435\u0442');

    const jis = bytes(
      crlf([...BASE_HEADERS, 'Content-Type: text/plain; charset=iso-2022-jp', '', '']),
      new Uint8Array([
        0x1b, 0x24, 0x42, 0x24, 0x33, 0x24, 0x73, 0x24, 0x4b, 0x24, 0x41, 0x24, 0x4f, 0x1b, 0x28,
        0x42,
      ]),
    );
    expect((await parseMessage(jis)).text).toContain('\u3053\u3093\u306b\u3061\u306f');

    const sjis = bytes(
      crlf([...BASE_HEADERS, 'Content-Type: text/plain; charset=shift_jis', '', '']),
      new Uint8Array([0x93, 0xfa, 0x96, 0x7b]),
    );
    expect((await parseMessage(sjis)).text).toContain('\u65e5\u672c');

    const cp1252 = bytes(
      crlf([...BASE_HEADERS, 'Content-Type: text/plain; charset=windows-1252', '', '']),
      new Uint8Array([0x80, 0x20, 0x35]),
    );
    expect((await parseMessage(cp1252)).text).toContain('\u20ac 5');
  });

  it('keeps an attached message/rfc822 as a non-previewable attachment', async () => {
    const inner = crlf([
      'From: Inner <inner@example.net>',
      'Subject: Inner',
      'Message-ID: <inner@example.net>',
      '',
      'Inner body',
    ]);
    const raw = utf8(
      crlf([
        ...BASE_HEADERS,
        'Content-Type: multipart/mixed; boundary="mx"',
        '',
        '--mx',
        'Content-Type: text/plain; charset=utf-8',
        '',
        'Forwarding as attachment.',
        '--mx',
        'Content-Type: message/rfc822',
        'Content-Disposition: attachment',
        '',
        inner,
        '--mx--',
        '',
      ]),
    );
    const m = await parseMessage(raw);
    expect(m.text).toContain('Forwarding as attachment.');
    const att = m.attachments.find((a) => a.mimeType === 'message/rfc822');
    expect(att).toBeDefined();
    expect(att!.filename).toBe('attachment.eml');
    expect(att!.preview).toBe('none');
    expect(new TextDecoder().decode(att!.content)).toContain('Inner body');
  });

  it('exposes the raw header block and delivery headers', async () => {
    const raw = simpleMessage(
      [
        'Delivered-To: alias@example.org',
        'Delivered-To: owner@example.org',
        'X-Original-To: alias@example.org',
        'Envelope-To: owner@example.org',
      ],
      'body',
    );
    const m = await parseMessage(raw);
    expect(m.rawHeaders.startsWith('From: Ann Example <ann@example.com>\r\nTo: Owner')).toBe(true);
    expect(m.rawHeaders).toContain('Envelope-To: owner@example.org');
    expect(m.rawHeaders).not.toContain('body');
    expect(m.headers.deliveredTo).toEqual(['alias@example.org', 'owner@example.org']);
    expect(m.headers.xOriginalTo).toEqual(['alias@example.org']);
    expect(m.headers.envelopeTo).toEqual(['owner@example.org']);
  });

  it('flattens address groups and drops entries without an address', async () => {
    const raw = utf8(
      crlf([
        'From: a@example.com',
        'To: Team: b@example.com, "C" <c@example.com>;, undisclosed-recipients:;',
        'Content-Type: text/plain',
        '',
        'x',
      ]),
    );
    const m = await parseMessage(raw);
    expect(m.headers.to.map((a) => a.address)).toEqual(['b@example.com', 'c@example.com']);
    expect(m.headers.from).toEqual([{ name: null, address: 'a@example.com' }]);
  });

  it('strips bidi controls and control characters from display names', async () => {
    const raw = utf8(
      crlf([
        'From: =?utf-8?b?' + b64('Bank\u202eSupport\u0007') + '?= <x@example.com>',
        'Content-Type: text/plain',
        '',
        'x',
      ]),
    );
    const m = await parseMessage(raw);
    expect(m.headers.from[0]!.name).toBe('BankSupport');
  });
});

describe('parseMessage: identifiers and dates', () => {
  it('handles missing Message-ID and Date', async () => {
    const m = await parseMessage(utf8(crlf(['From: a@example.com', 'Subject: x', '', 'body'])));
    expect(m.headers.messageId).toBeNull();
    expect(m.headers.date).toBeNull();
    expect(m.headers.references).toEqual([]);
    expect(m.headers.inReplyTo).toBeNull();
  });

  it('takes the first of duplicate Message-IDs and flags the conflict', async () => {
    const m = await parseMessage(
      utf8(crlf(['Message-ID: <first@example.com>', 'Message-ID: <second@example.com>', '', 'x'])),
    );
    expect(m.headers.messageId).toBe('<first@example.com>');
    expect(m.headers.messageIdConflict).toBe(true);
  });

  it('rejects garbage Message-IDs and accepts bare ones', () => {
    expect(normalizeMessageId('garbage')).toBeNull();
    expect(normalizeMessageId('<>')).toBeNull();
    expect(normalizeMessageId('<null@example.com>')).toBeNull();
    expect(normalizeMessageId('<a b@example.com>')).toBeNull();
    expect(normalizeMessageId(`<${'a'.repeat(400)}@example.com>`)).toBeNull();
    expect(normalizeMessageId('abc123@example.com')).toBe('<abc123@example.com>');
    expect(normalizeMessageId('  <Case.Kept@Example.COM> (comment)')).toBe(
      '<Case.Kept@Example.COM>',
    );
  });

  it('parses References, removes self references and bounds the list', async () => {
    const refs = Array.from({ length: 300 }, (_, i) => `<r${i}@example.com>`).join(' ');
    const raw = utf8(
      crlf([
        'Message-ID: <self@example.com>',
        `References: ${refs} <self@example.com> garbage <r5@example.com>`,
        'In-Reply-To: <self@example.com> <r299@example.com>',
        '',
        'x',
      ]),
    );
    const m = await parseMessage(raw, { limits: { maxReferences: 10 } });
    expect(m.headers.references).toHaveLength(10);
    expect(m.headers.references[0]).toBe('<r0@example.com>');
    expect(m.headers.references.at(-1)).toBe('<r299@example.com>');
    expect(m.headers.references).not.toContain('<self@example.com>');
    expect(m.headers.inReplyTo).toBe('<r299@example.com>');
    expect(parseMessageIdList('a@example.com b@example.com')).toEqual([
      '<a@example.com>',
      '<b@example.com>',
    ]);
  });

  it('treats unparseable or implausible dates as null', async () => {
    for (const date of [
      'not a date',
      'Mon, 32 Foo 99999 99:99:99 +9999',
      'Thu, 01 Jan 1800 00:00:00 +0000',
    ]) {
      const m = await parseMessage(utf8(crlf([`Date: ${date}`, '', 'x'])));
      expect(m.headers.date, date).toBeNull();
    }
    const m = await parseMessage(
      utf8(crlf(['Date: Tue, 1 Jul 2003 10:52:37 +0200 (CEST)', '', 'x'])),
    );
    expect(m.headers.date).toBe(Date.UTC(2003, 6, 1, 8, 52, 37));
  });
});

describe('parseMessage: limits and malformed input', () => {
  it('rejects oversized raw input', async () => {
    await expectParseError(simpleMessage([], 'x'.repeat(2048)), 'too_large', { maxRawBytes: 1024 });
  });

  it('rejects excessive MIME nesting', async () => {
    const depth = 40;
    const lines: string[] = [...BASE_HEADERS, 'Content-Type: multipart/mixed; boundary="b0"', ''];
    for (let i = 0; i < depth; i += 1)
      lines.push(`--b${i}`, `Content-Type: multipart/mixed; boundary="b${i + 1}"`, '');
    lines.push(`--b${depth}`, 'Content-Type: text/plain', '', 'deep');
    for (let i = depth; i >= 0; i -= 1) lines.push(`--b${i}--`);
    await expectParseError(utf8(crlf(lines)), 'nesting_too_deep', { maxNestingDepth: 16 });
  });

  it('rejects too many parts', async () => {
    const lines: string[] = [...BASE_HEADERS, 'Content-Type: multipart/mixed; boundary="p"', ''];
    for (let i = 0; i < 120; i += 1) lines.push('--p', 'Content-Type: text/plain', '', `part ${i}`);
    lines.push('--p--');
    await expectParseError(utf8(crlf(lines)), 'too_many_parts', { maxParts: 50 });
  });

  it('rejects oversized headers', async () => {
    const raw = utf8(crlf([...BASE_HEADERS, `X-Junk: ${'a'.repeat(300_000)}`, '', 'x']));
    await expectParseError(raw, 'headers_too_large', { maxHeaderBytes: 64 * 1024 });
  });

  it('truncates attachments, text and HTML instead of failing', async () => {
    const lines: string[] = [...BASE_HEADERS, 'Content-Type: multipart/mixed; boundary="p"', ''];
    lines.push('--p', 'Content-Type: text/plain', '', 'x'.repeat(5_000));
    for (let i = 0; i < 12; i += 1)
      lines.push(
        '--p',
        'Content-Type: application/octet-stream',
        `Content-Disposition: attachment; filename="f${i}.bin"`,
        '',
        'data',
      );
    lines.push('--p--');
    const m = await parseMessage(utf8(crlf(lines)), {
      limits: { maxAttachments: 5, maxTextChars: 1_000 },
    });
    expect(m.attachments).toHaveLength(5);
    expect(m.truncated.attachments).toBe(true);
    expect(m.text!.length).toBe(1_000);
    expect(m.truncated.text).toBe(true);

    const html = await parseMessage(simpleMessage([], `<p>${'y'.repeat(5_000)}</p>`, 'text/html'), {
      limits: { maxHtmlChars: 100 },
    });
    expect(html.html!.length).toBe(100);
    expect(html.truncated.html).toBe(true);
  });

  it('enforces the time budget between phases with an injected clock', async () => {
    let t = 0;
    const now = (): number => (t += 10_000);
    await expect(
      parseMessage(simpleMessage([], 'x'), { now, limits: { timeBudgetMs: 5_000 } }),
    ).rejects.toSatisfy(
      (e: unknown) => e instanceof MailParseError && e.code === 'time_budget_exceeded',
    );
  });

  it('never throws untyped errors on garbage', async () => {
    const random = mulberry32(42);
    const samples: Uint8Array[] = [
      new Uint8Array(0),
      utf8('\r\n\r\n'),
      utf8('no headers at all'),
      utf8(
        'Content-Type: multipart/mixed; boundary="x"\r\n\r\n--x\r\nContent-Type: text/plain\r\n\r\nunterminated',
      ),
      utf8('Content-Type: multipart/mixed; boundary=""\r\n\r\n--\r\n--'),
      utf8('Content-Transfer-Encoding: base64\r\n\r\n!!!!not base64!!!!'),
      utf8('Content-Type: text/plain; charset=x-unknown-charset\r\n\r\nbody'),
      utf8('Content-Transfer-Encoding: quoted-printable\r\n\r\n=ZZ=\r\n=0'),
      new Uint8Array(Array.from({ length: 4096 }, () => int(random, 256))),
      utf8(`Subject: ${'=?utf-8?b?!!?='.repeat(500)}\r\n\r\nx`),
      utf8('From: <<<@@@>>>, ,,, "unterminated\r\nTo: ;;;\r\n\r\nx'),
    ];
    for (const raw of samples) {
      try {
        const m = await parseMessage(raw);
        expect(typeof m.rawHeaders).toBe('string');
      } catch (error) {
        expect(error).toBeInstanceOf(MailParseError);
      }
    }
  });

  it('survives seeded mutations of a valid multipart message', async () => {
    const random = mulberry32(7);
    const base = utf8(
      crlf([
        ...BASE_HEADERS,
        'Content-Type: multipart/mixed; boundary="mx"',
        '',
        '--mx',
        'Content-Type: multipart/alternative; boundary="alt"',
        '',
        '--alt',
        'Content-Type: text/plain; charset=utf-8',
        'Content-Transfer-Encoding: quoted-printable',
        '',
        'Hello =C3=A9',
        '--alt',
        'Content-Type: text/html; charset=utf-8',
        '',
        '<p>Hello</p>',
        '--alt--',
        '--mx',
        'Content-Type: image/png; name="a.png"',
        'Content-Transfer-Encoding: base64',
        '',
        b64(PNG_BYTES),
        '--mx--',
        '',
      ]),
    );
    const started = performance.now();
    for (let i = 0; i < 300; i += 1) {
      const copy = Array.from(base);
      for (let k = 0; k < 1 + int(random, 8); k += 1) {
        const at = int(random, copy.length);
        const op = int(random, 3);
        if (op === 0) copy[at] = int(random, 256);
        else if (op === 1) copy.splice(at, int(random, 30));
        else copy.splice(at, 0, ...copy.slice(at, at + int(random, 60)));
      }
      try {
        await parseMessage(new Uint8Array(copy));
      } catch (error) {
        expect(error, `iteration ${i}`).toBeInstanceOf(MailParseError);
      }
    }
    expect(performance.now() - started).toBeLessThan(30_000);
  });
});

describe('sanitizeFilename', () => {
  it.each([
    ['../../etc/passwd', '_._etc_passwd'],
    ['..\\..\\boot.ini', '_.._boot.ini'],
    ['.hidden', 'hidden'],
    ['...', 'attachment'],
    ['', 'attachment'],
    ['   ', 'attachment'],
    ['CON', '_CON'],
    ['con.txt', '_con.txt'],
    ['LPT1.doc', '_LPT1.doc'],
    ['report.pdf.', 'report.pdf'],
    ['a\u0000b\u0007c.txt', 'abc.txt'],
    ['invoice\u202efdp.exe', 'invoicefdp.exe'],
    ['zero\u200bwidth.txt', 'zerowidth.txt'],
    ['what?<>|*:".txt', 'what_______.txt'],
    ['Cafe\u0301.txt', 'Caf\u00e9.txt'],
  ])('%j -> %j', (input, expected) => {
    expect(sanitizeFilename(input)).toBe(expected);
  });

  it('caps the length in bytes and keeps the extension', () => {
    const out = sanitizeFilename(`${'\u00e9'.repeat(400)}.pdf`);
    expect(Buffer.byteLength(out)).toBeLessThanOrEqual(200);
    expect(out.endsWith('.pdf')).toBe(true);
  });

  it('uses the fallback and never returns an empty string', () => {
    expect(sanitizeFilename(null, { fallback: 'attachment.png' })).toBe('attachment.png');
    expect(sanitizeFilename('/', { fallback: '' })).toBe('_');
    expect(sanitizeFilename('\u202e\u200b', { fallback: '..' })).toBe('attachment');
  });
});

describe('classifyAttachment', () => {
  const jpeg = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0, 0x10]);
  const gif = new TextEncoder().encode('GIF89a....');
  const webp = new Uint8Array([
    ...new TextEncoder().encode('RIFF'),
    0,
    0,
    0,
    0,
    ...new TextEncoder().encode('WEBPVP8 '),
  ]);
  const pdf = new TextEncoder().encode('%PDF-1.4\n');
  const svg = new TextEncoder().encode('<svg xmlns="http://www.w3.org/2000/svg"></svg>');
  const html = new TextEncoder().encode('<!DOCTYPE html><script>alert(1)</script>');
  const zip = new Uint8Array([0x50, 0x4b, 0x03, 0x04, 0, 0]);

  it.each<[string, Uint8Array, string]>([
    ['image/png', PNG_BYTES, 'image'],
    ['image/jpeg', jpeg, 'image'],
    ['image/jpg', jpeg, 'image'],
    ['IMAGE/GIF; name=x.gif', gif, 'image'],
    ['image/webp', webp, 'image'],
    ['application/pdf', pdf, 'pdf'],
    ['text/plain; charset=utf-8', new TextEncoder().encode('hello \u00e9'), 'text'],
    ['image/png', jpeg, 'none'],
    ['image/png', svg, 'none'],
    ['image/svg+xml', svg, 'none'],
    ['text/html', html, 'none'],
    ['text/plain', html, 'none'],
    ['text/plain', zip, 'none'],
    ['text/plain', new Uint8Array([0x68, 0x00, 0x69]), 'none'],
    ['text/plain', new Uint8Array([0xc3, 0x28]), 'none'],
    ['application/pdf', html, 'none'],
    ['application/octet-stream', pdf, 'none'],
    ['application/zip', zip, 'none'],
    ['application/vnd.openxmlformats-officedocument.wordprocessingml.document', zip, 'none'],
    ['application/javascript', new TextEncoder().encode('alert(1)'), 'none'],
    ['image/bmp', new TextEncoder().encode('BM....'), 'none'],
    ['garbage', PNG_BYTES, 'none'],
  ])('%s -> %s', (mimeType, content, expected) => {
    expect(classifyAttachment({ mimeType, content })).toBe(expected);
  });
});

describe('htmlToText and makeSnippet', () => {
  it('renders blocks, lists and breaks, and drops non-rendered content', () => {
    const text = htmlToText(
      '<h1>Title</h1><p>Para <b>bold</b><br>next</p><ul><li>one</li><li>two</li></ul><script>alert(1)</script><style>p{}</style><pre>  keep\n  spaces</pre>',
    );
    expect(text).toBe('Title\n\nPara bold\nnext\n\n- one\n- two\n\n  keep\n  spaces');
  });

  it('can skip quoted history', () => {
    expect(
      htmlToText(
        '<p>Mine</p><div class="gmail_quote">On X wrote:<blockquote>Theirs</blockquote></div>',
        { skipQuotes: true },
      ),
    ).toBe('Mine');
  });

  it('strips preheader padding, quoted history and caps at 200 characters', () => {
    const padding = '\u200c\u00a0\u034f '.repeat(150);
    const snippet = makeSnippet({
      text: `Big sale today${padding}now\n\nOn Mon, Ann wrote:\n> old`,
    });
    expect(snippet).toBe('Big sale today now');
    expect(makeSnippet({ text: 'word '.repeat(100) }).length).toBeLessThanOrEqual(200);
    expect(makeSnippet({ text: '> quoted\nreal reply' })).toBe('real reply');
  });

  it('does not split emoji or combined characters at the cap', () => {
    const snippet = makeSnippet(
      { text: 'a'.repeat(199) + '\u{1f468}\u200d\u{1f469}\u200d\u{1f467}' + 'tail' },
      200,
    );
    expect(snippet.endsWith('\u{1f468}\u200d\u{1f469}\u200d\u{1f467}')).toBe(true);
  });

  it('falls back to HTML without quotes', () => {
    expect(
      makeSnippet({ text: null, html: '<p>Hello&nbsp;there</p><blockquote>old</blockquote>' }),
    ).toBe('Hello there');
  });
});

describe('extractProviderMessage', () => {
  it('builds the ProviderMessage header part from raw bytes', async () => {
    const raw = simpleMessage(
      ['References: <root@example.com>', 'In-Reply-To: <root@example.com>', 'Cc: c@example.net'],
      'Body text here',
    );
    const pm = await extractProviderMessage(raw, {
      key: 'INBOX:1:42',
      threadKey: null,
      mailboxKeys: ['INBOX'],
      flags: { seen: false, flagged: false, answered: false, draft: false },
      receivedAt: Date.UTC(2026, 0, 6, 9, 1),
    });
    expect(pm).toMatchObject({
      key: 'INBOX:1:42',
      sizeBytes: raw.byteLength,
      snippet: 'Body text here',
      hasAttachments: false,
      headers: {
        messageId: '<msg-1@example.com>',
        inReplyTo: '<root@example.com>',
        references: ['<root@example.com>'],
        subject: 'Hello',
        cc: [{ name: null, address: 'c@example.net' }],
        bcc: [],
      },
    });
  });
});
