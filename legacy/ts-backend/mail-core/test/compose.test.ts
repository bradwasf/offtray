import { describe, expect, it } from 'vitest';
import type { EmailAddress } from '@shm/contracts';
import {
  baseSubject,
  buildMimeMessage,
  buildReplyDraft,
  ComposeError,
  composeWarnings,
  forwardSubject,
  parseAddressInput,
  parseMessage,
  replySubject,
  validateRecipients,
  type BuildMimeInput,
  type ReplyIdentity,
  type ReplySource,
} from '../src';
import { findViolations } from './helpers/html-invariants';
import { PNG_BYTES } from './helpers/raw';

const addr = (address: string, name: string | null = null): EmailAddress => ({ name, address });
const text = (raw: Uint8Array): string => new TextDecoder().decode(raw);

const BASE: BuildMimeInput = {
  identity: { name: 'Owner Example', address: 'owner@example.org' },
  to: [addr('ann@example.com', 'Ann')],
  cc: [],
  bcc: [],
  subject: 'Hello',
  text: 'Body text',
  html: null,
  messageId: '<fixed-1@example.org>',
  date: Date.UTC(2026, 0, 6, 9, 0, 0),
};

async function expectComposeError(
  input: BuildMimeInput,
  code: string,
  field?: string,
): Promise<void> {
  await expect(buildMimeMessage(input)).rejects.toSatisfy(
    (e: unknown) =>
      e instanceof ComposeError && e.code === code && (field === undefined || e.field === field),
  );
}

describe('buildMimeMessage', () => {
  it('round-trips through parseMessage', async () => {
    const built = await buildMimeMessage({
      ...BASE,
      to: [addr('ann@example.com', 'Ann Example'), addr('bob@example.net')],
      cc: [addr('carol@example.com', 'Carol')],
      inReplyTo: '<parent@example.com>',
      references: ['<root@example.com>', '<parent@example.com>'],
    });
    const parsed = await parseMessage(built.raw);
    expect(built.messageId).toBe('<fixed-1@example.org>');
    expect(parsed.headers).toMatchObject({
      from: [{ name: 'Owner Example', address: 'owner@example.org' }],
      to: [
        { name: 'Ann Example', address: 'ann@example.com' },
        { name: null, address: 'bob@example.net' },
      ],
      cc: [{ name: 'Carol', address: 'carol@example.com' }],
      subject: 'Hello',
      messageId: '<fixed-1@example.org>',
      inReplyTo: '<parent@example.com>',
      references: ['<root@example.com>', '<parent@example.com>'],
      date: Date.UTC(2026, 0, 6, 9, 0, 0),
    });
    expect(parsed.text?.trim()).toBe('Body text');
    expect(built.envelope).toEqual({
      from: 'owner@example.org',
      to: ['ann@example.com', 'bob@example.net', 'carol@example.com'],
    });
  });

  it('never writes a Bcc header when transmitting, but the envelope includes Bcc', async () => {
    const built = await buildMimeMessage({ ...BASE, bcc: [addr('secret@example.net', 'Secret')] });
    const raw = text(built.raw);
    expect(raw).not.toMatch(/^bcc:/im);
    expect(raw).not.toContain('secret@example.net');
    expect(built.envelope.to).toContain('secret@example.net');
    expect((await parseMessage(built.raw)).headers.bcc).toEqual([]);
  });

  it('keeps Bcc in the archive copy for the owner', async () => {
    const built = await buildMimeMessage({
      ...BASE,
      bcc: [addr('secret@example.net')],
      purpose: 'archive',
    });
    expect((await parseMessage(built.raw)).headers.bcc).toEqual([
      { name: null, address: 'secret@example.net' },
    ]);
  });

  it('allows a draft without recipients but not a transmitted message', async () => {
    await expect(buildMimeMessage({ ...BASE, to: [], purpose: 'archive' })).resolves.toBeDefined();
    await expectComposeError({ ...BASE, to: [] }, 'no_recipients');
  });

  it('has no client fingerprint headers and uses CRLF', async () => {
    const raw = text((await buildMimeMessage(BASE)).raw);
    expect(raw).not.toMatch(/^x-mailer:/im);
    expect(raw).not.toMatch(/nodemailer/i);
    expect(raw).not.toMatch(/^user-agent:/im);
    expect(
      raw
        .split('\n')
        .filter((l) => l.length > 0)
        .every((l) => l.endsWith('\r')),
    ).toBe(true);
  });

  it('is deterministic for an explicit message id and date', async () => {
    const input: BuildMimeInput = {
      ...BASE,
      html: '<p>Hi <b>there</b></p>',
      attachments: [{ filename: 'a.png', mimeType: 'image/png', content: PNG_BYTES }],
    };
    const a = await buildMimeMessage(input);
    const b = await buildMimeMessage(input);
    expect(text(a.raw)).toBe(text(b.raw));
  });

  it('generates a Message-ID on the identity domain', async () => {
    const { messageId } = await buildMimeMessage({
      ...BASE,
      messageId: undefined,
      identity: { name: null, address: 'me@b\u00fccher.example' },
      randomId: () => 'r4nd0m',
    });
    expect(messageId).toBe('<r4nd0m@xn--bcher-kva.example>');
  });

  it('builds multipart/alternative for HTML and sanitizes it', async () => {
    const built = await buildMimeMessage({
      ...BASE,
      text: null,
      html: '<p onclick="x()">Hi <a href="javascript:alert(1)">x</a><img src="https://tracker.test/p.gif"></p><script>alert(1)</script>',
    });
    const raw = text(built.raw);
    expect(raw).toMatch(/Content-Type: multipart\/alternative/i);
    const parsed = await parseMessage(built.raw);
    expect(parsed.html).toBeTruthy();
    expect(findViolations(parsed.html!)).toEqual([]);
    expect(parsed.html).not.toContain('<img');
    expect(parsed.html).not.toContain('script');
    expect(parsed.text).toContain('Hi');
  });

  it('encodes Unicode subjects, names and filenames (RFC 2047 / RFC 2231) and round-trips them', async () => {
    const subject = 'Gr\u00fc\u00dfe \u2014 \u65e5\u672c\u8a9e \u{1f600} '.repeat(4).trim();
    const built = await buildMimeMessage({
      ...BASE,
      identity: { name: 'J\u00fcrgen \u00d6ster', address: 'owner@example.org' },
      to: [addr('ann@example.com', '\u0410\u043d\u043d\u0430, "Q"')],
      subject,
      attachments: [
        {
          filename: 'R\u00e9sum\u00e9 \u65e5\u672c.pdf',
          mimeType: 'application/pdf',
          content: new TextEncoder().encode('%PDF-1.4\n'),
        },
        {
          filename: '../../evil\u202e.png',
          mimeType: 'image/png',
          content: PNG_BYTES,
          contentId: 'logo@example.org',
          inline: true,
        },
      ],
    });
    const raw = text(built.raw);
    const headerBlock = raw.slice(0, raw.indexOf('\r\n\r\n'));
    expect(/^[\x20-\x7e\r\n\t]*$/.test(headerBlock)).toBe(true);
    const parsed = await parseMessage(built.raw);
    expect(parsed.headers.subject).toBe(subject);
    expect(parsed.headers.from[0]!.name).toBe('J\u00fcrgen \u00d6ster');
    expect(parsed.headers.to[0]!.name).toBe('\u0410\u043d\u043d\u0430, "Q"');
    const names = parsed.attachments.map((a) => a.originalFilename);
    expect(names).toContain('R\u00e9sum\u00e9 \u65e5\u672c.pdf');
    expect(names).toContain('_.._evil.png');
    const inline = parsed.attachments.find((a) => a.contentId === 'logo@example.org');
    expect(inline?.preview).toBe('image');
  });

  it('rejects header injection in every header-bearing field', async () => {
    await expectComposeError(
      { ...BASE, subject: 'Hi\r\nBcc: victim@example.com' },
      'header_injection',
      'subject',
    );
    await expectComposeError({ ...BASE, subject: 'Hi\nX: y' }, 'header_injection', 'subject');
    await expectComposeError({ ...BASE, subject: 'Hi\u0000' }, 'header_injection', 'subject');
    await expectComposeError(
      { ...BASE, to: [addr('ann@example.com\r\nBcc: x@example.com')] },
      'header_injection',
      'to[0]',
    );
    await expectComposeError(
      { ...BASE, cc: [addr('c@example.com', 'Evil\r\nBcc: x@example.com')] },
      'header_injection',
      'cc[0]',
    );
    await expectComposeError(
      { ...BASE, identity: { name: 'Me\nX-Evil: 1', address: 'owner@example.org' } },
      'header_injection',
      'from',
    );
    await expectComposeError(
      { ...BASE, inReplyTo: '<a@example.com>\r\nX: y' },
      'header_injection',
      'inReplyTo',
    );
    await expectComposeError(
      { ...BASE, references: ['<a@example.com>', '<b@example.com>\nX: y'] },
      'header_injection',
      'references[1]',
    );
    await expectComposeError(
      { ...BASE, messageId: '<a@example.com>\r\n' },
      'header_injection',
      'messageId',
    );
  });

  it('rejects invalid addresses, ids, dates and too many recipients', async () => {
    await expectComposeError({ ...BASE, to: [addr('not-an-address')] }, 'invalid_address', 'to[0]');
    await expectComposeError({ ...BASE, to: [addr('a@localhost')] }, 'invalid_address');
    await expectComposeError({ ...BASE, to: [addr('"quoted"@example.com')] }, 'invalid_address');
    await expectComposeError(
      { ...BASE, identity: { name: null, address: 'nope' } },
      'invalid_identity',
    );
    await expectComposeError({ ...BASE, messageId: 'garbage' }, 'invalid_message_id');
    await expectComposeError({ ...BASE, date: Number.NaN }, 'invalid_date');
    const many = Array.from({ length: 301 }, (_, i) => addr(`u${i}@example.com`));
    await expectComposeError({ ...BASE, to: many }, 'too_many_recipients');
    await expectComposeError({ ...BASE, limits: { maxMessageBytes: 200 } }, 'too_large');
  });
});

describe('validateRecipients and parseAddressInput', () => {
  it('de-duplicates across fields with To winning', () => {
    const r = validateRecipients({
      to: [addr('Ann@Example.com', 'Ann'), addr('ann@example.com')],
      cc: [addr('ANN@example.com'), addr('bob@example.com')],
      bcc: [addr('bob@example.com'), addr('carol@example.com')],
    });
    expect(r.ok).toBe(true);
    expect(r.to.map((a) => a.address)).toEqual(['Ann@Example.com']);
    expect(r.cc.map((a) => a.address)).toEqual(['bob@example.com']);
    expect(r.bcc.map((a) => a.address)).toEqual(['carol@example.com']);
  });

  it('flags display names that contain a different address', () => {
    const r = validateRecipients({
      to: [addr('attacker@example.net', 'ceo@example.com')],
      cc: [],
      bcc: [],
    });
    expect(r.ok).toBe(true);
    expect(r.warnings).toEqual([{ field: 'to', index: 0, code: 'display_name_contains_address' }]);
    expect(
      validateRecipients({
        to: [addr('ceo@example.com', 'CEO (ceo@example.com)')],
        cc: [],
        bcc: [],
      }).warnings,
    ).toEqual([]);
  });

  it('reports non-ASCII local parts and control characters', () => {
    const r = validateRecipients({
      to: [
        addr('j\u00fcrgen@example.com'),
        addr('a\u0007b@example.com'),
        addr('ok@b\u00fccher.example'),
      ],
      cc: [],
      bcc: [],
    });
    expect(r.issues.map((i) => i.code)).toEqual(['non_ascii_local_part', 'invalid_address']);
    expect(r.to.map((a) => a.address)).toEqual(['ok@b\u00fccher.example']);
  });

  it('parses free-form input with the library parser', () => {
    expect(
      parseAddressInput(
        'Ann <ann@example.com>, bob@example.org; "Team" <team@example.net>, broken@',
      ),
    ).toEqual({
      addresses: [
        addr('ann@example.com', 'Ann'),
        addr('bob@example.org'),
        addr('team@example.net', 'Team'),
      ],
      invalid: 1,
    });
    expect(parseAddressInput('a@example.com\r\nBcc: b@example.com')).toEqual({
      addresses: [],
      invalid: 1,
    });
  });
});

describe('subjects', () => {
  it.each([
    ['Hello', 'Re: Hello', 'Fwd: Hello'],
    ['Re: Hello', 'Re: Hello', 'Fwd: Re: Hello'],
    ['RE: re: Re:Hello', 'Re: Hello', 'Fwd: RE: re: Re:Hello'],
    ['Re[2]: Hello', 'Re: Hello', 'Fwd: Re[2]: Hello'],
    ['AW: Hallo', 'Re: Hallo', 'Fwd: AW: Hallo'],
    ['SV: Hej', 'Re: Hej', 'Fwd: SV: Hej'],
    ['Antw: Hoi', 'Re: Hoi', 'Fwd: Antw: Hoi'],
    ['\u56de\u590d\uff1a\u4f60\u597d', 'Re: \u4f60\u597d', 'Fwd: \u56de\u590d\uff1a\u4f60\u597d'],
    ['Fwd: Hello', 'Re: Fwd: Hello', 'Fwd: Hello'],
    ['FW: WG: Hello', 'Re: FW: WG: Hello', 'Fwd: Hello'],
    ['', 'Re:', 'Fwd:'],
    ['Return policy', 'Re: Return policy', 'Fwd: Return policy'],
  ])('%j', (subject, reply, forward) => {
    expect(replySubject(subject)).toBe(reply);
    expect(forwardSubject(subject)).toBe(forward);
  });

  it('computes the base subject', () => {
    expect(baseSubject('Re: Fwd: AW: Topic')).toBe('Topic');
  });
});

describe('buildReplyDraft', () => {
  const identities: ReplyIdentity[] = [
    { id: 'id-main', address: 'owner@example.org', name: 'Owner', isDefault: true },
    { id: 'id-alias', address: 'alias@example.org', name: 'Owner Alias', isDefault: false },
  ];

  const source = (overrides: Partial<ReplySource['headers']> = {}): ReplySource => ({
    headers: {
      from: [addr('ann@example.com', 'Ann')],
      to: [addr('owner@example.org', 'Owner'), addr('bob@example.com', 'Bob')],
      cc: [addr('carol@example.com', 'Carol'), addr('alias@example.org')],
      replyTo: [],
      subject: 'Plans',
      messageId: '<m3@example.com>',
      references: ['<m1@example.com>', '<m2@example.com>'],
      date: Date.UTC(2026, 0, 6, 9, 0),
      deliveredTo: [],
      xOriginalTo: [],
      envelopeTo: [],
      ...overrides,
    },
    text: 'Original text',
    html: '<p>Original <img src="https://tracker.test/x.png"></p>',
    attachments: [
      { partRef: 'p0', filename: 'logo.png', mimeType: 'image/png', sizeBytes: 10, inline: true },
      {
        partRef: 'p1',
        filename: 'doc.pdf',
        mimeType: 'application/pdf',
        sizeBytes: 10,
        inline: false,
      },
    ],
  });

  const addrs = (list: EmailAddress[]) => list.map((a) => a.address);

  it('reply goes to the sender only', () => {
    const d = buildReplyDraft(source(), 'reply', identities);
    expect(addrs(d.to)).toEqual(['ann@example.com']);
    expect(d.cc).toEqual([]);
    expect(d.subject).toBe('Re: Plans');
    expect(d.inReplyTo).toBe('<m3@example.com>');
    expect(d.references).toEqual(['<m1@example.com>', '<m2@example.com>', '<m3@example.com>']);
  });

  it('reply honours Reply-To', () => {
    const d = buildReplyDraft(
      source({ replyTo: [addr('list@example.net', 'List')] }),
      'reply',
      identities,
    );
    expect(addrs(d.to)).toEqual(['list@example.net']);
  });

  it('reply-all includes everyone except all of the owner addresses, de-duplicated', () => {
    const d = buildReplyDraft(
      source({
        cc: [
          addr('carol@example.com'),
          addr('ALIAS@example.org'),
          addr('bob@example.com'),
          addr('ann@example.com'),
        ],
      }),
      'reply_all',
      identities,
    );
    expect(addrs(d.to)).toEqual(['ann@example.com', 'bob@example.com']);
    expect(addrs(d.cc)).toEqual(['carol@example.com']);
  });

  it('reply-all with Reply-To keeps the other recipients', () => {
    const d = buildReplyDraft(
      source({ replyTo: [addr('list@example.net')] }),
      'reply_all',
      identities,
    );
    expect(addrs(d.to)).toEqual(['list@example.net', 'bob@example.com']);
    expect(addrs(d.cc)).toEqual(['carol@example.com']);
  });

  it('replying to a message the owner sent goes to its recipients', () => {
    const s = source({
      from: [addr('owner@example.org')],
      to: [addr('dave@example.com')],
      cc: [addr('erin@example.com')],
    });
    expect(addrs(buildReplyDraft(s, 'reply', identities).to)).toEqual(['dave@example.com']);
    const all = buildReplyDraft(s, 'reply_all', identities);
    expect(addrs(all.to)).toEqual(['dave@example.com']);
    expect(addrs(all.cc)).toEqual(['erin@example.com']);
  });

  it('a note to self replies to self', () => {
    const s = source({
      from: [addr('owner@example.org')],
      to: [addr('owner@example.org')],
      cc: [],
    });
    expect(addrs(buildReplyDraft(s, 'reply_all', identities).to)).toEqual(['owner@example.org']);
    expect(addrs(buildReplyDraft(s, 'reply', identities).to)).toEqual(['owner@example.org']);
  });

  it('chooses the identity the message was delivered to', () => {
    expect(
      buildReplyDraft(source({ deliveredTo: ['alias@example.org'] }), 'reply', identities)
        .identityId,
    ).toBe('id-alias');
    expect(
      buildReplyDraft(source({ to: [addr('Alias@Example.org')], cc: [] }), 'reply', identities)
        .identityId,
    ).toBe('id-alias');
    expect(
      buildReplyDraft(source({ to: [addr('x@example.com')], cc: [] }), 'reply', identities)
        .identityId,
    ).toBe('id-main');
    expect(buildReplyDraft(source(), 'reply', []).identityId).toBeNull();
  });

  it('forward has no recipients, no thread headers and carries non-inline attachments', () => {
    const d = buildReplyDraft(source(), 'forward', identities);
    expect(d.to).toEqual([]);
    expect(d.cc).toEqual([]);
    expect(d.subject).toBe('Fwd: Plans');
    expect(d.inReplyTo).toBeNull();
    expect(d.references).toEqual([]);
    expect(d.forwardAttachments).toEqual(['p1']);
    expect(d.quoted.text).toContain('---------- Forwarded message ---------');
  });

  it('quotes safely: no images or remote references', () => {
    const d = buildReplyDraft(source(), 'reply', identities, { timezone: 'America/New_York' });
    expect(d.quoted.html).not.toContain('tracker');
    expect(d.quoted.html).not.toContain('<img');
    expect(findViolations(d.quoted.html)).toEqual([]);
    expect(d.quoted.text).toContain('> Original text');
    expect(d.quoted.text.replace(/\u202f/g, ' ')).toContain(
      'On Jan 6, 2026, 4:00 AM, Ann <ann@example.com> wrote:',
    );
  });

  it('works on a missing Message-ID', () => {
    const d = buildReplyDraft(source({ messageId: null }), 'reply', identities);
    expect(d.inReplyTo).toBeNull();
    expect(d.references).toEqual(['<m1@example.com>', '<m2@example.com>']);
  });

  it('accepts a ParsedMessage directly', async () => {
    const built = await buildMimeMessage({
      ...BASE,
      to: [addr('owner@example.org')],
      identity: { name: 'Ann', address: 'ann@example.com' },
    });
    const parsed = await parseMessage(built.raw);
    const d = buildReplyDraft(parsed, 'reply', identities);
    expect(addrs(d.to)).toEqual(['ann@example.com']);
    expect(d.inReplyTo).toBe('<fixed-1@example.org>');
  });
});

describe('composeWarnings', () => {
  it('warns about a mentioned but missing attachment, ignoring quoted text', () => {
    expect(
      composeWarnings({
        subject: 'Report',
        text: 'Please find the report attached.',
        html: null,
        attachments: [],
        recipientCount: 1,
      }),
    ).toEqual(['missing_attachment']);
    expect(
      composeWarnings({
        subject: 'Bericht',
        text: 'Anbei der Bericht.',
        html: null,
        attachments: [],
        recipientCount: 1,
      }),
    ).toEqual(['missing_attachment']);
    expect(
      composeWarnings({
        subject: 'Re: x',
        text: 'Thanks!\n\nOn Mon, Ann wrote:\n> see attached',
        html: null,
        attachments: [],
        recipientCount: 1,
      }),
    ).toEqual([]);
    expect(
      composeWarnings({
        subject: 'x',
        text: 'attached',
        html: null,
        attachments: [{ sizeBytes: 10 }],
        recipientCount: 1,
      }),
    ).toEqual([]);
    expect(
      composeWarnings({
        subject: 'x',
        text: null,
        html: '<p>I have attached it</p><blockquote>old</blockquote>',
        attachments: [],
        recipientCount: 1,
      }),
    ).toEqual(['missing_attachment']);
  });

  it('warns about blank subject, many recipients and oversize', () => {
    expect(
      composeWarnings({
        subject: '  ',
        text: 'hi',
        html: null,
        attachments: [{ sizeBytes: 30 * 1024 * 1024 }],
        recipientCount: 40,
      }),
    ).toEqual(['blank_subject', 'many_recipients', 'oversize']);
  });
});
