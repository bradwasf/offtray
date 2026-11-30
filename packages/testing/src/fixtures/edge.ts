/**
 * Edge cases for the MIME parser, threading and the UI: malformed and missing
 * headers, duplicate and missing Message-IDs, reference loops, legacy
 * charsets, RFC 2047/2231 encodings, deep and nested multipart, attached
 * messages, huge headers, thousands of recipients, zero-byte attachments and
 * hostile filenames. All bytes are synthetic.
 */
import { formatRfc5322Date, HOUR, MINUTE } from '../time';
import { b64, bytes, CRLF, latin1, message, stdHeaders } from './raw';
import type { FixtureOptions, MailFixture } from './types';

export function edgeCaseFixtures({ now }: FixtureOptions): MailFixture[] {
  const out: MailFixture[] = [];
  let n = 0;
  const at = () => now - ++n * 37 * MINUTE;
  const add = (id: string, description: string, tags: string[], raw: Uint8Array) => {
    out.push({ id: `edge-${id}`, description, tags: ['edge', ...tags], raw, receivedAt: at() });
  };
  const H = (id: string, subject: string, extra: Partial<Parameters<typeof stdHeaders>[0]> = {}) =>
    stdHeaders({ id: `edge-${id}`, subject, date: now - HOUR * 2 - n * MINUTE, ...extra });
  const plain = [
    'MIME-Version: 1.0',
    'Content-Type: text/plain; charset=utf-8',
    'Content-Transfer-Encoding: 8bit',
  ];

  /* ------------------------------------------------------------ threading */
  add(
    'missing-message-id',
    'No Message-ID header at all. Threading must not crash and must not merge it with other messages.',
    ['threading', 'malformed'],
    message(
      [...H('missing-message-id', 'A message without a Message-ID', { messageId: null }), ...plain],
      'This message has no Message-ID header.\r\n',
    ),
  );
  add(
    'duplicate-message-id-a',
    'First of two different messages sharing one Message-ID. Both must be stored; neither may overwrite the other.',
    ['threading', 'duplicate-id'],
    message(
      [
        ...H('dup-a', 'Duplicate id: first message', { messageId: '<duplicate-id@edge.example>' }),
        ...plain,
      ],
      'First body. Same Message-ID as another, different content.\r\n',
    ),
  );
  add(
    'duplicate-message-id-b',
    'Second of two different messages sharing one Message-ID, with a different sender and subject.',
    ['threading', 'duplicate-id'],
    message(
      [
        ...H('dup-b', 'Duplicate id: second, unrelated message', {
          messageId: '<duplicate-id@edge.example>',
          from: 'Someone Else <someone.else@edge.example>',
        }),
        ...plain,
      ],
      'Second body. Unrelated to the first, but reuses its Message-ID.\r\n',
    ),
  );
  add(
    'reference-loop-a',
    'A replies to B and B replies to A. Threading must terminate.',
    ['threading', 'loop'],
    message(
      [
        ...H('loop-a', 'Re: Loop', {
          messageId: '<loop-a@edge.example>',
          extra: ['In-Reply-To: <loop-b@edge.example>', 'References: <loop-b@edge.example>'],
        }),
        ...plain,
      ],
      'Loop A.\r\n',
    ),
  );
  add(
    'reference-loop-b',
    'B replies to A and A replies to B. Threading must terminate.',
    ['threading', 'loop'],
    message(
      [
        ...H('loop-b', 'Re: Loop', {
          messageId: '<loop-b@edge.example>',
          extra: ['In-Reply-To: <loop-a@edge.example>', 'References: <loop-a@edge.example>'],
        }),
        ...plain,
      ],
      'Loop B.\r\n',
    ),
  );
  add(
    'self-reference',
    'In-Reply-To and References point at the message itself.',
    ['threading', 'loop'],
    message(
      [
        ...H('self', 'Re: Myself', {
          messageId: '<self-ref@edge.example>',
          extra: [
            'In-Reply-To: <self-ref@edge.example>',
            'References: <self-ref@edge.example> <self-ref@edge.example>',
          ],
        }),
        ...plain,
      ],
      'I reply to myself.\r\n',
    ),
  );
  add(
    'unknown-parent',
    'Replies to a message that does not exist locally.',
    ['threading'],
    message(
      [
        ...H('orphan', 'Re: A conversation you never saw', {
          extra: [
            'In-Reply-To: <never-delivered@edge.example>',
            'References: <root-never-delivered@edge.example> <never-delivered@edge.example>',
          ],
        }),
        ...plain,
      ],
      'Orphan reply.\r\n',
    ),
  );
  const manyRefs = Array.from({ length: 500 }, (_, i) => `<ref-${i}@edge.example>`).join(
    `${CRLF} `,
  );
  add(
    'references-500',
    'References header with 500 ids. Must be bounded, not quadratic.',
    ['threading', 'huge-header'],
    message(
      [
        ...H('refs500', 'Re: Very long thread', {
          extra: [`References: ${manyRefs}`, 'In-Reply-To: <ref-499@edge.example>'],
        }),
        ...plain,
      ],
      'Five hundred references.\r\n',
    ),
  );
  add(
    'references-malformed',
    'References without angle brackets, with commas, comments and garbage.',
    ['threading', 'malformed'],
    message(
      [
        ...H('refsbad', 'Re: Malformed references', {
          extra: [
            'References: ref-1@edge.example, (comment) <ref-2@edge.example> <<<broken>> <>',
            'In-Reply-To: not an id at all',
          ],
        }),
        ...plain,
      ],
      'Malformed references.\r\n',
    ),
  );

  /* ------------------------------------------------------ malformed headers */
  add(
    'missing-from',
    'No From header. The UI must show an explicit unknown sender.',
    ['malformed'],
    message(
      H('nofrom', 'No sender')
        .filter((l) => !l.startsWith('From:'))
        .concat(plain),
      'Who sent this?\r\n',
    ),
  );
  add(
    'missing-date',
    'No Date header. Receive time must be used.',
    ['malformed'],
    message(
      H('nodate', 'No date')
        .filter((l) => !l.startsWith('Date:'))
        .concat(plain),
      'When was this sent?\r\n',
    ),
  );
  add(
    'invalid-date',
    'Date header that cannot be parsed.',
    ['malformed'],
    message(
      H('baddate', 'Unparseable date')
        .filter((l) => !l.startsWith('Date:'))
        .concat(['Date: sometime next week, probably', ...plain]),
      'Bad date.\r\n',
    ),
  );
  add(
    'future-date',
    'Date header 40 years after now. Sorting must not pin it to the top forever.',
    ['malformed'],
    message(
      H('future', 'From the future')
        .filter((l) => !l.startsWith('Date:'))
        .concat([`Date: ${formatRfc5322Date(now + 40 * 365 * 24 * HOUR)}`, ...plain]),
      'Greetings from the future.\r\n',
    ),
  );
  add(
    'missing-subject',
    'No Subject header.',
    ['malformed'],
    message(
      H('nosubject', 'x')
        .filter((l) => !l.startsWith('Subject:'))
        .concat(plain),
      'No subject line.\r\n',
    ),
  );
  add(
    'duplicate-subject',
    'Two Subject headers with different values.',
    ['malformed'],
    message(
      [...H('dupsubj', 'First subject'), 'Subject: Second subject', ...plain],
      'Two subjects.\r\n',
    ),
  );
  add(
    'duplicate-from',
    'Two From headers. The UI must not silently pick the friendlier one.',
    ['malformed', 'spoofing'],
    message(
      [...H('dupfrom', 'Two senders'), 'From: Second Sender <second@edge.example>', ...plain],
      'Two senders.\r\n',
    ),
  );
  add(
    'header-without-colon',
    'A garbage line without a colon inside the header block.',
    ['malformed'],
    message(
      [...H('nocolon', 'Garbage header line'), 'This line is not a header', ...plain],
      'Body after garbage header.\r\n',
    ),
  );
  add(
    'leading-continuation',
    'The header block starts with a folded continuation line.',
    ['malformed'],
    message(
      ['   continuation without a header', ...H('leadcont', 'Leading continuation'), ...plain],
      'Body.\r\n',
    ),
  );
  add(
    'lf-only',
    'Bare LF line endings throughout.',
    ['malformed', 'line-endings'],
    new Uint8Array(
      Buffer.from(
        [...H('lfonly', 'LF line endings'), ...plain].join('\n') + '\n\nLine one.\nLine two.\n',
        'utf8',
      ),
    ),
  );
  add(
    'long-header-line',
    'A single unfolded 5000-character header line (exceeds the 998 limit).',
    ['malformed', 'huge-header'],
    message(
      [...H('longline', 'Unfolded long header'), `X-Long: ${'x'.repeat(5000)}`, ...plain],
      'Long header line above.\r\n',
    ),
  );
  add(
    'raw-utf8-headers',
    'Unencoded UTF-8 in headers (RFC 6532 style).',
    ['charset', 'unicode'],
    message(
      [
        ...H('utf8hdr', 'Grüße aus Zürich: 東京 و القاهرة', {
          from: 'Zoë Ångström <zoe@edge.example>',
        }),
        ...plain,
      ],
      'Raw UTF-8 headers.\r\n',
    ),
  );
  add(
    'display-name-spoof',
    'Display name that looks like a different address. The real address must always be visible.',
    ['spoofing'],
    message(
      [
        ...H('spoof', 'Action required on your account', {
          from: '"security@accounts.postwick.example" <attacker@spoof.invalid>',
        }),
        ...plain,
      ],
      'Display-name spoofing.\r\n',
    ),
  );
  add(
    'homograph-sender',
    'Sender domain with a Cyrillic "о" in an otherwise familiar name.',
    ['spoofing', 'unicode'],
    message(
      [
        ...H('homograph', 'Password reset', { from: 'Postwick <support@pоstwick.example>' }),
        ...plain,
      ],
      'Homograph domain.\r\n',
    ),
  );
  add(
    'bidi-display-name',
    'Right-to-left override inside a display name and subject.',
    ['spoofing', 'bidi'],
    message(
      [
        ...H('bidiname', `Invoice ‮fdp.exe‬ attached`, {
          from: `"Billing ‮gnillib‬" <billing@edge.example>`,
        }),
        ...plain,
      ],
      'Bidi override in headers.\r\n',
    ),
  );

  /* --------------------------------------------------------------- charsets */
  add(
    'charset-iso-8859-1',
    'Latin-1 body and Q-encoded Latin-1 subject.',
    ['charset'],
    message(
      [
        ...H('latin1', '=?ISO-8859-1?Q?Caf=E9_cr=E8me_br=FBl=E9e?='),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=ISO-8859-1',
        'Content-Transfer-Encoding: 8bit',
      ],
      latin1("Cr\xe8me br\xfbl\xe9e et caf\xe9, s'il vous pla\xeet. \xa3 \xb5 \xbd\r\n"),
    ),
  );
  add(
    'charset-windows-1252',
    'Windows-1252 smart quotes, euro sign and dashes.',
    ['charset'],
    message(
      [
        ...H('cp1252', 'Windows-1252 punctuation'),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=windows-1252',
        'Content-Transfer-Encoding: 8bit',
      ],
      [
        0x93, 0x51, 0x75, 0x6f, 0x74, 0x65, 0x64, 0x94, 0x20, 0x96, 0x20, 0x80, 0x34, 0x32, 0x20,
        0x85, 0x0d, 0x0a,
      ],
    ),
  );
  add(
    'charset-shift-jis',
    'Shift_JIS Japanese body.',
    ['charset', 'cjk'],
    message(
      [
        ...H('sjis', '=?Shift_JIS?B?grGC8YLJgr+CzQ==?='),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=Shift_JIS',
        'Content-Transfer-Encoding: 8bit',
      ],
      [
        0x82, 0xb1, 0x82, 0xf1, 0x82, 0xc9, 0x82, 0xbf, 0x82, 0xcd, 0x81, 0x41, 0x93, 0xfa, 0x96,
        0x7b, 0x8c, 0xea, 0x0d, 0x0a,
      ],
    ),
  );
  add(
    'charset-iso-2022-jp',
    'ISO-2022-JP (7-bit with escape sequences).',
    ['charset', 'cjk'],
    message(
      [
        ...H('jis', '=?ISO-2022-JP?B?GyRCJDMkcyRLJEEkTxsoQg==?='),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=ISO-2022-JP',
        'Content-Transfer-Encoding: 7bit',
      ],
      [
        0x1b, 0x24, 0x42, 0x24, 0x33, 0x24, 0x73, 0x24, 0x4b, 0x24, 0x41, 0x24, 0x4f, 0x1b, 0x28,
        0x42, 0x0d, 0x0a,
      ],
    ),
  );
  add(
    'charset-gb2312',
    'GB2312 Chinese body.',
    ['charset', 'cjk'],
    message(
      [
        ...H('gb', '=?GB2312?B?xOO6ww==?='),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=GB2312',
        'Content-Transfer-Encoding: 8bit',
      ],
      [0xc4, 0xe3, 0xba, 0xc3, 0x0d, 0x0a],
    ),
  );
  add(
    'charset-koi8-r',
    'KOI8-R Russian body.',
    ['charset'],
    message(
      [
        ...H('koi8', '=?KOI8-R?B?8NLJ18XU?='),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=KOI8-R',
        'Content-Transfer-Encoding: 8bit',
      ],
      [0xf0, 0xd2, 0xc9, 0xd7, 0xc5, 0xd4, 0x0d, 0x0a],
    ),
  );
  add(
    'charset-unknown',
    'Declared charset that does not exist.',
    ['charset', 'malformed'],
    message(
      [
        ...H('unknowncs', 'Unknown charset'),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=x-made-up-charset',
        'Content-Transfer-Encoding: 8bit',
      ],
      latin1('Bytes in an unknown charset: \xe9\xe8\xff\r\n'),
    ),
  );
  add(
    'charset-mislabelled',
    'Declared UTF-8 but contains Latin-1 bytes (invalid UTF-8).',
    ['charset', 'malformed'],
    message(
      [
        ...H('mislabel', 'Mislabelled charset'),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=utf-8',
        'Content-Transfer-Encoding: 8bit',
      ],
      latin1('Caf\xe9 au lait, na\xefve r\xe9sum\xe9\r\n'),
    ),
  );

  /* ---------------------------------------------------------- RFC 2047/2231 */
  add(
    'rfc2047-mixed',
    'Subject mixing B and Q encoded words, adjacent words and plain text; encoded display name containing a comma.',
    ['rfc2047', 'unicode'],
    message(
      [
        ...H(
          '2047',
          '=?UTF-8?B?w4lwaXNvZGU=?= =?UTF-8?Q?_douze=3A?= plain text =?UTF-8?Q?=E2=80=94_fin?=',
          { from: '=?UTF-8?Q?M=C3=BCller=2C_J=C3=BCrgen?= <juergen@edge.example>' },
        ),
        ...plain,
      ],
      'RFC 2047 headers.\r\n',
    ),
  );
  add(
    'rfc2047-malformed',
    'Unterminated and invalid encoded words.',
    ['rfc2047', 'malformed'],
    message(
      [
        ...H(
          '2047bad',
          '=?UTF-8?Q?unterminated encoded word and =?UTF-8?B?***not-base64***?= and =?bogus?X?zz?=',
        ),
        ...plain,
      ],
      'Broken encoded words.\r\n',
    ),
  );
  const boundary2231 = 'b2231';
  add(
    'rfc2231-filenames',
    'RFC 2231 encoded and continued filenames (percent-encoded UTF-8, split across parameters).',
    ['rfc2231', 'attachment'],
    message(
      [
        ...H('2231', 'RFC 2231 filenames'),
        'MIME-Version: 1.0',
        `Content-Type: multipart/mixed; boundary="${boundary2231}"`,
      ],
      `--${boundary2231}${CRLF}Content-Type: text/plain; charset=utf-8${CRLF}${CRLF}Two attachments with encoded names.${CRLF}`,
      `--${boundary2231}${CRLF}Content-Type: application/pdf; name*=UTF-8''%E2%82%AC%20rates%20%C3%BCber.pdf${CRLF}Content-Disposition: attachment; filename*=UTF-8''%E2%82%AC%20rates%20%C3%BCber.pdf${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}${b64('%PDF-1.4 placeholder')}${CRLF}`,
      `--${boundary2231}${CRLF}Content-Type: text/plain${CRLF}Content-Disposition: attachment;${CRLF} filename*0*=UTF-8''%E6%97%A5%E6%9C%AC%E8%AA%9E%20;${CRLF} filename*1*=%E3%81%AE%E3%83%95%E3%82%A1%E3%82%A4%E3%83%AB;${CRLF} filename*2=.txt${CRLF}${CRLF}continued filename${CRLF}`,
      `--${boundary2231}--${CRLF}`,
    ),
  );

  /* -------------------------------------------------------------- structure */
  add(
    'nested-multipart',
    'mixed > alternative > (text, related > (html, inline image)) + attachment.',
    ['structure'],
    message(
      [
        ...H('nested', 'Nested multipart'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="m1"',
      ],
      `--m1${CRLF}Content-Type: multipart/alternative; boundary="a1"${CRLF}${CRLF}`,
      `--a1${CRLF}Content-Type: text/plain; charset=utf-8${CRLF}${CRLF}Plain alternative.${CRLF}`,
      `--a1${CRLF}Content-Type: multipart/related; boundary="r1"${CRLF}${CRLF}`,
      `--r1${CRLF}Content-Type: text/html; charset=utf-8${CRLF}${CRLF}<p>HTML with <img src="cid:dot@edge.example" alt="dot"></p>${CRLF}`,
      `--r1${CRLF}Content-Type: image/gif${CRLF}Content-ID: <dot@edge.example>${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==${CRLF}`,
      `--r1--${CRLF}--a1--${CRLF}`,
      `--m1${CRLF}Content-Type: text/csv; name=data.csv${CRLF}Content-Disposition: attachment; filename=data.csv${CRLF}${CRLF}a,b${CRLF}1,2${CRLF}`,
      `--m1--${CRLF}`,
    ),
  );
  const depth = 60;
  const open = Array.from(
    { length: depth },
    (_, i) => `--d${i}${CRLF}Content-Type: multipart/mixed; boundary="d${i + 1}"${CRLF}${CRLF}`,
  ).join('');
  const close = Array.from({ length: depth }, (_, i) => `--d${depth - i}--${CRLF}`).join('');
  add(
    'deep-nesting',
    `${depth} levels of nested multipart/mixed. Parsers must enforce a depth limit without crashing.`,
    ['structure', 'limits'],
    message(
      [
        ...H('deep', 'Deeply nested multipart'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="d0"',
      ],
      open,
      `--d${depth}${CRLF}Content-Type: text/plain${CRLF}${CRLF}The innermost part.${CRLF}`,
      close,
      `--d0--${CRLF}`,
    ),
  );
  const inner = [
    'From: Original Sender <original@edge.example>',
    'To: Fixture Recipient <recipient@edge.example>',
    'Subject: The original message',
    `Date: ${formatRfc5322Date(now - 30 * HOUR)}`,
    'Message-ID: <inner-original@edge.example>',
    'MIME-Version: 1.0',
    'Content-Type: multipart/mixed; boundary="inner"',
    '',
    `--inner${CRLF}Content-Type: text/plain; charset=utf-8${CRLF}${CRLF}The original body.${CRLF}--inner${CRLF}Content-Type: text/plain; name=notes.txt${CRLF}Content-Disposition: attachment; filename=notes.txt${CRLF}${CRLF}Attachment inside the attached message.${CRLF}--inner--${CRLF}`,
  ].join(CRLF);
  add(
    'attached-message',
    'A forwarded message/rfc822 part that itself carries an attachment.',
    ['structure', 'rfc822'],
    message(
      [
        ...H('rfc822', 'Fwd: The original message'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="outer"',
      ],
      `--outer${CRLF}Content-Type: text/plain; charset=utf-8${CRLF}${CRLF}See the attached message.${CRLF}`,
      `--outer${CRLF}Content-Type: message/rfc822${CRLF}Content-Disposition: attachment; filename="original.eml"${CRLF}${CRLF}${inner}${CRLF}`,
      `--outer--${CRLF}`,
    ),
  );
  let nestedMsg = `Subject: Level 0${CRLF}Message-ID: <rfc822-level-0@edge.example>${CRLF}Content-Type: text/plain${CRLF}${CRLF}Innermost forwarded text.${CRLF}`;
  for (let i = 1; i <= 3; i++) {
    nestedMsg = `Subject: Fwd: Level ${i}${CRLF}Message-ID: <rfc822-level-${i}@edge.example>${CRLF}MIME-Version: 1.0${CRLF}Content-Type: multipart/mixed; boundary="lvl${i}"${CRLF}${CRLF}--lvl${i}${CRLF}Content-Type: message/rfc822${CRLF}${CRLF}${nestedMsg}${CRLF}--lvl${i}--${CRLF}`;
  }
  add(
    'forward-chain',
    'message/rfc822 nested four levels deep.',
    ['structure', 'rfc822'],
    message(
      [
        ...H('fwdchain', 'Fwd: Fwd: Fwd: Fwd: Level 4'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="lvl4"',
      ],
      `--lvl4${CRLF}Content-Type: message/rfc822${CRLF}${CRLF}${nestedMsg}${CRLF}--lvl4--${CRLF}`,
    ),
  );
  add(
    'broken-boundary',
    'Boundary declared but the closing delimiter never appears and one part is truncated.',
    ['structure', 'malformed'],
    message(
      [
        ...H('brokenb', 'Truncated multipart'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="never-closed"',
      ],
      `--never-closed${CRLF}Content-Type: text/plain${CRLF}${CRLF}First part.${CRLF}--never-closed${CRLF}Content-Type: application/octet-stream${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}AAAA`,
    ),
  );
  add(
    'missing-boundary',
    'multipart/mixed without a boundary parameter.',
    ['structure', 'malformed'],
    message(
      [
        ...H('noboundary', 'Multipart without boundary'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed',
      ],
      'No boundary, so this is all one opaque body.\r\n',
    ),
  );
  add(
    'base64-garbage',
    'Base64 body containing invalid characters and wrong padding.',
    ['encoding', 'malformed'],
    message(
      [
        ...H('b64bad', 'Broken base64'),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=utf-8',
        'Content-Transfer-Encoding: base64',
      ],
      'SGVsbG8g!!d29y*bGQ===\r\n====\r\n',
    ),
  );
  add(
    'qp-invalid',
    'Quoted-printable with invalid escapes and soft breaks.',
    ['encoding', 'malformed'],
    message(
      [
        ...H('qpbad', 'Broken quoted-printable'),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=utf-8',
        'Content-Transfer-Encoding: quoted-printable',
      ],
      'Bad escape =ZZ and =4 and a soft break =\r\nhere =\r\n',
    ),
  );
  add(
    'no-content-type',
    'No MIME headers at all: plain RFC 822 text.',
    ['structure'],
    message(H('nomime', 'No content type'), 'Just text, no MIME headers.\r\n'),
  );
  add(
    'headers-only',
    'Header block without a blank line or body.',
    ['structure', 'malformed'],
    bytes(
      [...H('headonly', 'Headers only'), 'MIME-Version: 1.0', 'Content-Type: text/plain'].join(
        CRLF,
      ),
      CRLF,
    ),
  );
  add(
    'nul-in-body',
    'NUL and other control bytes inside a text body.',
    ['encoding', 'malformed'],
    message(
      [...H('nul', 'Control bytes'), ...plain],
      'Before',
      [0x00, 0x07, 0x1b],
      '[31mafter\r\n',
    ),
  );
  add(
    'very-long-line',
    'A 100 000-character body line without line breaks.',
    ['limits'],
    message(
      [...H('longbody', 'Very long body line'), ...plain],
      `${'All work and no play. '.repeat(4546)}\r\n`,
    ),
  );
  add(
    'format-flowed',
    'text/plain; format=flowed; delsp=yes.',
    ['structure'],
    message(
      [
        ...H('flowed', 'Format flowed'),
        'MIME-Version: 1.0',
        'Content-Type: text/plain; charset=utf-8; format=flowed; delsp=yes',
      ],
      'This paragraph is soft- \r\nwrapped and should be joined \r\nby a flowed-aware renderer.\r\n\r\n> Quoted flowed text.\r\n',
    ),
  );
  add(
    'html-only',
    'Only an HTML part, no text alternative.',
    ['structure'],
    message(
      [
        ...H('htmlonly', 'HTML only'),
        'MIME-Version: 1.0',
        'Content-Type: text/html; charset=utf-8',
      ],
      '<p>Only <b>HTML</b> here.</p>\r\n',
    ),
  );
  add(
    'unknown-alternative',
    'multipart/alternative whose only part has an unknown type.',
    ['structure'],
    message(
      [
        ...H('unkalt', 'Unknown alternative'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/alternative; boundary="u"',
      ],
      `--u${CRLF}Content-Type: application/x-unknown-format${CRLF}${CRLF}opaque${CRLF}--u--${CRLF}`,
    ),
  );
  add(
    'calendar-only',
    'A bare text/calendar body.',
    ['structure', 'calendar'],
    message(
      [
        ...H('calonly', 'Invitation without text'),
        'MIME-Version: 1.0',
        'Content-Type: text/calendar; method=REQUEST; charset=utf-8',
      ],
      `BEGIN:VCALENDAR${CRLF}VERSION:2.0${CRLF}METHOD:REQUEST${CRLF}BEGIN:VEVENT${CRLF}UID:edge-cal@edge.example${CRLF}SUMMARY:Edge case meeting${CRLF}END:VEVENT${CRLF}END:VCALENDAR${CRLF}`,
    ),
  );

  /* ------------------------------------------------------------------ sizes */
  const hugeSubject = Array.from({ length: 800 }, (_, i) => `segment-${i}`).join(' ');
  add(
    'huge-subject',
    `Subject of ${hugeSubject.length} characters, folded.`,
    ['limits', 'huge-header'],
    message(
      [
        ...H('hugesubj', hugeSubject.replace(/(.{1,900})(\s|$)/g, `$1${CRLF} `).trimEnd()),
        ...plain,
      ],
      'Huge subject above.\r\n',
    ),
  );
  const to = Array.from({ length: 5000 }, (_, i) => `r${i}@list${i % 7}.example`).join(`,${CRLF} `);
  const cc = Array.from({ length: 1000 }, (_, i) => `"Recipient ${i}" <cc${i}@example.org>`).join(
    `,${CRLF} `,
  );
  add(
    'thousands-of-recipients',
    '5000 To and 1000 Cc recipients. Lists must virtualise and reply-all must warn.',
    ['limits', 'recipients'],
    message(
      [
        ...H('recipients', 'Announcement to everyone').filter((l) => !l.startsWith('To:')),
        `To: ${to}`,
        `Cc: ${cc}`,
        ...plain,
      ],
      'Hello, everyone.\r\n',
    ),
  );

  /* ------------------------------------------------------------ attachments */
  add(
    'zero-byte-attachment',
    'An attachment with zero bytes of content.',
    ['attachment'],
    message(
      [
        ...H('zerobyte', 'Empty attachment'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="z"',
      ],
      `--z${CRLF}Content-Type: text/plain${CRLF}${CRLF}One empty attachment follows.${CRLF}`,
      `--z${CRLF}Content-Type: application/octet-stream; name="empty.bin"${CRLF}Content-Disposition: attachment; filename="empty.bin"${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}${CRLF}`,
      `--z--${CRLF}`,
    ),
  );
  const hostileNames: Array<[string, string]> = [
    ['path-traversal-unix', `filename="../../../../etc/passwd"`],
    [
      'path-traversal-windows',
      `filename="..\\\\..\\\\Windows\\\\System32\\\\drivers\\\\etc\\\\hosts"`,
    ],
    ['absolute-path', `filename="/Users/shared/.ssh/authorized_keys"`],
    ['bidi-override', `filename*=UTF-8''invoice%E2%80%AEfdp.exe`],
    ['nul-byte', `filename*=UTF-8''report%00.pdf.exe`],
    ['control-chars', `filename*=UTF-8''bell%07escape%1B%5B31m.txt`],
    ['crlf-injection', `filename*=UTF-8''note%0D%0AContent-Type%3A%20text%2Fhtml.txt`],
    ['reserved-device-name', `filename="CON.txt"`],
    ['dotfile', `filename=".htaccess"`],
    ['trailing-dots-spaces', `filename="harmless.txt.   ...   "`],
    ['very-long-name', `filename="${'a'.repeat(300)}.pdf"`],
    ['double-extension', `filename="photo.jpg.html"`],
    ['empty-name', `filename=""`],
  ];
  add(
    'hostile-filenames',
    'Attachments whose names attempt path traversal, bidi spoofing, control characters, header injection and device names. Names must be sanitised for display and download.',
    ['attachment', 'hostile-filename'],
    message(
      [
        ...H('hostilenames', 'Files for you'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="hf"',
      ],
      `--hf${CRLF}Content-Type: text/plain${CRLF}${CRLF}Attachments with hostile names.${CRLF}`,
      ...hostileNames.map(
        ([id, param]) =>
          `--hf${CRLF}Content-Type: application/octet-stream${CRLF}Content-Disposition: attachment; ${param}${CRLF}X-Fixture-Name: ${id}${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}${b64(`synthetic content for ${id}`)}${CRLF}`,
      ),
      `--hf--${CRLF}`,
    ),
  );
  add(
    'misleading-content-type',
    'An attachment declared image/png whose bytes are HTML with script. Must never be previewed as HTML.',
    ['attachment', 'hostile-filename'],
    message(
      [
        ...H('mime-mismatch', 'Picture'),
        'MIME-Version: 1.0',
        'Content-Type: multipart/mixed; boundary="mm"',
      ],
      `--mm${CRLF}Content-Type: text/plain${CRLF}${CRLF}Here is the picture.${CRLF}`,
      `--mm${CRLF}Content-Type: image/png; name="picture.png"${CRLF}Content-Disposition: attachment; filename="picture.png"${CRLF}Content-Transfer-Encoding: base64${CRLF}${CRLF}${b64('<html><script>document.title="sniffed"</script></html>')}${CRLF}`,
      `--mm--${CRLF}`,
    ),
  );

  return out;
}
