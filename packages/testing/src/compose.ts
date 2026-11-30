/**
 * Raw RFC 5322 message construction.
 *
 * - `composeMessage` builds rich, well-formed MIME through nodemailer's
 *   MailComposer (alternatives, related CID images, attachments, calendar).
 *   Multipart boundaries are derived from the Message-ID so the output is
 *   byte-identical for identical input.
 * - `buildSimpleMessage` is a small synchronous builder for cheap bulk mail
 *   (the `large` dataset) and for the honest very-large-attachment message,
 *   whose exact size is computed without materialising the bytes.
 */
import MailComposer from 'nodemailer/lib/mail-composer';
import type { EmailAddress } from '@offtray/contracts';
import { stableHash } from './random';
import { formatRfc5322Date } from './time';
import type { HeaderMetadata } from './types';

export interface AttachmentSpec {
  filename: string;
  contentType: string;
  content: Uint8Array | string;
  /** Content-ID without angle brackets. Makes the part an inline related image. */
  cid?: string;
}

export interface ComposeSpec {
  /** With angle brackets, e.g. `<a1b2@mail.example.com>`. */
  messageId: string;
  /** Date header instant, epoch ms. */
  date: number;
  /** Sender's zone offset for the Date header. */
  tzOffsetMinutes?: number;
  from: EmailAddress;
  to?: EmailAddress[];
  cc?: EmailAddress[];
  bcc?: EmailAddress[];
  replyTo?: EmailAddress[];
  subject: string;
  inReplyTo?: string | null;
  references?: string[];
  text?: string;
  html?: string;
  attachments?: AttachmentSpec[];
  /** iCalendar invitation, added as a text/calendar alternative and attachment. */
  calendar?: { method: string; content: string };
  /** Extra headers (List-Unsubscribe, Auto-Submitted, ...). */
  headers?: Record<string, string>;
  /** Keep the Bcc header in the output (only for the sender's own copy). */
  keepBcc?: boolean;
}

const toComposerAddress = (a: EmailAddress) =>
  a.name === null ? a.address : { name: a.name, address: a.address };

/** Builds a complete RFC 5322 message with MailComposer. Deterministic for identical input. */
export async function composeMessage(spec: ComposeSpec): Promise<Uint8Array> {
  const composer = new MailComposer({
    from: toComposerAddress(spec.from),
    to: spec.to?.length ? spec.to.map(toComposerAddress) : undefined,
    cc: spec.cc?.length ? spec.cc.map(toComposerAddress) : undefined,
    bcc: spec.bcc?.length ? spec.bcc.map(toComposerAddress) : undefined,
    replyTo: spec.replyTo?.length ? spec.replyTo.map(toComposerAddress) : undefined,
    subject: spec.subject,
    messageId: spec.messageId,
    date: formatRfc5322Date(spec.date, spec.tzOffsetMinutes ?? 0),
    inReplyTo: spec.inReplyTo ?? undefined,
    references: spec.references?.length ? spec.references.join(' ') : undefined,
    text: spec.text,
    html: spec.html,
    icalEvent: spec.calendar
      ? { method: spec.calendar.method, content: spec.calendar.content, filename: 'invite.ics' }
      : undefined,
    attachments: spec.attachments?.map((a) => ({
      filename: a.filename,
      contentType: a.contentType,
      content: typeof a.content === 'string' ? a.content : Buffer.from(a.content),
      cid: a.cid,
    })),
    headers: spec.headers,
    baseBoundary: stableHash(`boundary:${spec.messageId}`, 12),
    newline: 'win',
    disableFileAccess: true,
    disableUrlAccess: true,
  });
  const node = composer.compile();
  if (spec.keepBcc) node.keepBcc = true;
  const built = await node.build();
  return new Uint8Array(built);
}

/** Provider metadata headers matching a ComposeSpec. */
export function headersFromSpec(spec: ComposeSpec): HeaderMetadata {
  return {
    messageId: spec.messageId,
    inReplyTo: spec.inReplyTo ?? null,
    references: spec.references ?? [],
    subject: spec.subject,
    date: Math.floor(spec.date / 1000) * 1000,
    from: [spec.from],
    to: spec.to ?? [],
    cc: spec.cc ?? [],
    bcc: spec.keepBcc ? (spec.bcc ?? []) : [],
    replyTo: spec.replyTo ?? [],
  };
}

/** Preview text: drops quoted replies and attribution lines, collapses whitespace. */
export function makeSnippet(text: string, max = 160): string {
  const lines = text.split(/\r?\n/);
  const kept: string[] = [];
  for (const line of lines) {
    if (/^\s*>/.test(line)) continue;
    if (/^On .+wrote:\s*$/.test(line)) break;
    if (/^-{2,}\s*Forwarded message/i.test(line)) break;
    kept.push(line);
  }
  const flat = kept.join(' ').replace(/\s+/g, ' ').trim();
  return flat.length > max ? `${flat.slice(0, max - 1).trimEnd()}…` : flat;
}

/* --------------------------------------------------- synchronous simple MIME */

/** RFC 2047 B-encoding for a header text, split on character boundaries. */
export function encodeHeaderText(value: string): string {
  if (/^[\x20-\x7e]*$/.test(value)) return value;
  const words: string[] = [];
  let chunk = '';
  for (const ch of value) {
    if (Buffer.byteLength(chunk + ch, 'utf8') > 45) {
      words.push(chunk);
      chunk = '';
    }
    chunk += ch;
  }
  if (chunk) words.push(chunk);
  return words.map((w) => `=?UTF-8?B?${Buffer.from(w, 'utf8').toString('base64')}?=`).join(' ');
}

export function formatAddress(a: EmailAddress): string {
  if (a.name === null || a.name === '') return a.address;
  const name = /^[\x20-\x7e]*$/.test(a.name)
    ? /^[A-Za-z0-9 !#$%&'*+\-/=?^_`{|}~]*$/.test(a.name)
      ? a.name
      : `"${a.name.replace(/(["\\])/g, '\\$1')}"`
    : encodeHeaderText(a.name);
  return `${name} <${a.address}>`;
}

export function formatAddressList(list: readonly EmailAddress[]): string {
  return list.map(formatAddress).join(',\r\n ');
}

/** Base64 in 76-character lines, every line terminated by CRLF. */
export function base64Lines(bytes: Uint8Array): string {
  const b64 = Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString('base64');
  let out = '';
  for (let i = 0; i < b64.length; i += 76) out += `${b64.slice(i, i + 76)}\r\n`;
  return out;
}

/** Exact length of `base64Lines(bytes)` for `n` input bytes. */
export function base64LinesLength(n: number): number {
  const len = 4 * Math.ceil(n / 3);
  return len + 2 * Math.ceil(len / 76);
}

export interface SimpleMessageSpec {
  messageId: string | null;
  date: number;
  tzOffsetMinutes?: number;
  from: EmailAddress;
  to: EmailAddress[];
  cc?: EmailAddress[];
  subject: string;
  inReplyTo?: string | null;
  references?: string[];
  text: string;
  headers?: Record<string, string>;
}

function headerBlock(spec: SimpleMessageSpec, contentType: string, extra: string[]): string {
  const h: string[] = [];
  h.push(`From: ${formatAddress(spec.from)}`);
  if (spec.to.length) h.push(`To: ${formatAddressList(spec.to)}`);
  if (spec.cc?.length) h.push(`Cc: ${formatAddressList(spec.cc)}`);
  h.push(`Subject: ${encodeHeaderText(spec.subject)}`);
  h.push(`Date: ${formatRfc5322Date(spec.date, spec.tzOffsetMinutes ?? 0)}`);
  if (spec.messageId) h.push(`Message-ID: ${spec.messageId}`);
  if (spec.inReplyTo) h.push(`In-Reply-To: ${spec.inReplyTo}`);
  if (spec.references?.length) h.push(`References: ${spec.references.join('\r\n ')}`);
  for (const [k, v] of Object.entries(spec.headers ?? {})) h.push(`${k}: ${v}`);
  h.push('MIME-Version: 1.0');
  h.push(`Content-Type: ${contentType}`);
  h.push(...extra);
  return h.join('\r\n') + '\r\n\r\n';
}

const textPartBody = (text: string) => base64Lines(new TextEncoder().encode(text));

/** A synchronous single-part text/plain message (UTF-8, base64 body). */
export function buildSimpleMessage(spec: SimpleMessageSpec): Uint8Array {
  const head = headerBlock(spec, 'text/plain; charset=utf-8', [
    'Content-Transfer-Encoding: base64',
  ]);
  return new TextEncoder().encode(head + textPartBody(spec.text));
}

/**
 * A message with one attachment whose bytes are produced on demand. The exact
 * size is known up front, so metadata can be honest without holding the bytes.
 */
export function lazyAttachmentMessage(
  spec: SimpleMessageSpec,
  attachment: { filename: string; contentType: string; size: number; bytes: () => Uint8Array },
): { sizeBytes: number; raw: () => Uint8Array } {
  const boundary = `=_lazy_${stableHash(`boundary:${spec.messageId ?? spec.subject}`, 12)}`;
  const head = headerBlock(spec, `multipart/mixed; boundary="${boundary}"`, []);
  const textPart =
    `--${boundary}\r\nContent-Type: text/plain; charset=utf-8\r\n` +
    `Content-Transfer-Encoding: base64\r\n\r\n${textPartBody(spec.text)}`;
  const attHead =
    `--${boundary}\r\nContent-Type: ${attachment.contentType}; name="${attachment.filename}"\r\n` +
    `Content-Transfer-Encoding: base64\r\n` +
    `Content-Disposition: attachment; filename="${attachment.filename}"\r\n\r\n`;
  const tail = `--${boundary}--\r\n`;
  const fixed = new TextEncoder().encode(head + textPart + attHead);
  const tailBytes = new TextEncoder().encode(tail);
  const sizeBytes = fixed.length + base64LinesLength(attachment.size) + tailBytes.length;
  return {
    sizeBytes,
    raw: () => {
      const data = attachment.bytes();
      if (data.length !== attachment.size) throw new Error('lazy attachment size mismatch');
      const body = Buffer.from(base64Lines(data), 'latin1');
      return new Uint8Array(Buffer.concat([fixed, body, tailBytes]));
    },
  };
}
