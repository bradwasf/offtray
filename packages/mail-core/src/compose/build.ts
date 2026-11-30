/**
 * Builds outgoing RFC 5322 messages with nodemailer's MailComposer. File and
 * URL access are disabled: content is only ever taken from memory.
 */
import { createHash, randomUUID } from 'node:crypto';
import type { EmailAddress } from '@shm/contracts';
import MailComposer from 'nodemailer/lib/mail-composer';
import { ComposeError } from '../errors';
import { normalizeMimeType } from '../mime/classify';
import { sanitizeFilename } from '../mime/filename';
import { normalizeMessageId } from '../mime/message-id';
import { htmlToText } from '../mime/text';
import { sanitizeComposeHtml } from '../sanitize/email';
import { checkAddress, normalizeDomain, validateRecipients, type RecipientLimits } from './address';

export interface OutgoingIdentity {
  name: string | null;
  address: string;
}

export interface OutgoingAttachment {
  filename: string;
  mimeType: string;
  content: Uint8Array;
  /** Content-ID (without brackets) for an inline part referenced from the HTML. */
  contentId?: string | null;
  inline?: boolean;
}

export interface BuildMimeInput {
  identity: OutgoingIdentity;
  to: readonly EmailAddress[];
  cc: readonly EmailAddress[];
  bcc: readonly EmailAddress[];
  subject: string;
  text: string | null;
  /** Rich body; sanitized with `sanitizeComposeHtml` before use. */
  html: string | null;
  attachments?: readonly OutgoingAttachment[];
  inReplyTo?: string | null;
  references?: readonly string[];
  /** Explicit Message-ID (`<left@right>`); generated from the identity's domain when absent. */
  messageId?: string;
  date: Date | number;
  /**
   * `transmit` (default): the message handed to the provider; the Bcc header
   * is never written. `archive`: the copy kept in Drafts/Sent for the owner;
   * Bcc is retained so the owner can see whom they blind-copied.
   */
  purpose?: 'transmit' | 'archive';
  limits?: Partial<BuildLimits>;
  /** Random part of a generated Message-ID. Injected for tests. */
  randomId?: () => string;
}

export interface BuildLimits extends RecipientLimits {
  /** Maximum size of the generated message in bytes. Default 25 MiB. */
  maxMessageBytes: number;
  maxSubjectChars: number;
  maxAttachments: number;
}

export const DEFAULT_BUILD_LIMITS: Readonly<BuildLimits> = Object.freeze({
  maxRecipients: 300,
  maxPerField: 500,
  maxMessageBytes: 25 * 1024 * 1024,
  maxSubjectChars: 998,
  maxAttachments: 100,
});

export interface BuiltMessage {
  raw: Uint8Array;
  messageId: string;
  envelope: { from: string; to: string[] };
}

// eslint-disable-next-line no-control-regex -- detecting header injection characters is the point
const INJECTION = /[\r\n\u0000]/;
// eslint-disable-next-line no-control-regex -- detecting control characters is the point
const OTHER_CONTROL = /[\u0001-\u0008\u000b\u000c\u000e-\u001f\u007f]/;

function checkHeaderValue(value: string, field: string): void {
  if (INJECTION.test(value)) {
    throw new ComposeError('header_injection', 'Header value contains a line break or NUL', {
      field,
    });
  }
  if (OTHER_CONTROL.test(value)) {
    throw new ComposeError('header_injection', 'Header value contains a control character', {
      field,
    });
  }
}

function messageIdOrThrow(value: string, field: string): string {
  checkHeaderValue(value, field);
  const normalized = normalizeMessageId(value);
  if (!normalized) throw new ComposeError('invalid_message_id', 'Invalid message id', { field });
  return normalized;
}

function toBuffer(content: Uint8Array): Buffer {
  return Buffer.from(content.buffer, content.byteOffset, content.byteLength);
}

/**
 * Builds a complete message. Guarantees: no Bcc header in a `transmit` build
 * (the envelope still includes Bcc recipients), no `X-Mailer` or other client
 * fingerprint, CRLF line endings, RFC 2047 encoded headers and RFC 2231
 * filenames for non-ASCII values, multipart/alternative when HTML is present,
 * and deterministic output for an explicit `messageId` and `date`.
 */
export async function buildMimeMessage(input: BuildMimeInput): Promise<BuiltMessage> {
  const limits: BuildLimits = { ...DEFAULT_BUILD_LIMITS, ...input.limits };
  const purpose = input.purpose ?? 'transmit';

  const identityIssue = checkAddress({
    name: input.identity.name,
    address: input.identity.address,
  });
  if (identityIssue) {
    throw new ComposeError(
      identityIssue === 'header_injection' ? 'header_injection' : 'invalid_identity',
      'Invalid sender identity',
      { field: 'from' },
    );
  }
  const fromAddress = input.identity.address.trim();
  const domain = normalizeDomain(fromAddress.slice(fromAddress.lastIndexOf('@') + 1));
  if (!domain)
    throw new ComposeError('invalid_identity', 'Invalid sender domain', { field: 'from' });

  const recipients = validateRecipients({ to: input.to, cc: input.cc, bcc: input.bcc }, limits);
  const firstIssue = recipients.issues[0];
  if (firstIssue) {
    throw new ComposeError(
      firstIssue.code === 'header_injection' ? 'header_injection' : 'invalid_address',
      'Invalid recipient address',
      {
        field: `${firstIssue.field}[${firstIssue.index}]`,
      },
    );
  }
  if (recipients.tooMany) throw new ComposeError('too_many_recipients', 'Too many recipients');
  if (purpose === 'transmit' && recipients.total === 0)
    throw new ComposeError('no_recipients', 'No recipients');

  const subject = typeof input.subject === 'string' ? input.subject : '';
  checkHeaderValue(subject, 'subject');
  if (subject.length > limits.maxSubjectChars)
    throw new ComposeError('too_large', 'Subject is too long', { field: 'subject' });

  const inReplyTo = input.inReplyTo ? messageIdOrThrow(input.inReplyTo, 'inReplyTo') : null;
  const references = (input.references ?? []).map((r, i) =>
    messageIdOrThrow(r, `references[${i}]`),
  );

  let messageId: string;
  if (input.messageId !== undefined) {
    messageId = messageIdOrThrow(input.messageId, 'messageId');
  } else {
    const random = (input.randomId ?? randomUUID)();
    messageId = messageIdOrThrow(`<${random}@${domain}>`, 'messageId');
  }

  const date = input.date instanceof Date ? input.date : new Date(input.date);
  if (!Number.isFinite(date.getTime()))
    throw new ComposeError('invalid_date', 'Invalid date', { field: 'date' });

  const html = input.html ? sanitizeComposeHtml(input.html) : null;
  let text = input.text ?? (html ? htmlToText(html) : '');
  text = text.replace(/\0/g, '');

  const attachments = input.attachments ?? [];
  if (attachments.length > limits.maxAttachments)
    throw new ComposeError('too_large', 'Too many attachments');
  const composerAttachments = attachments.map((att, i) => {
    if (!(att.content instanceof Uint8Array)) {
      throw new ComposeError('invalid_attachment', 'Attachment content must be bytes', {
        field: `attachments[${i}]`,
      });
    }
    const contentId = att.contentId ? att.contentId.trim().replace(/^<|>$/g, '') : null;
    if (contentId !== null && !/^[A-Za-z0-9!#$%&'*+\-/=?^_`{|}~.@]{1,250}$/.test(contentId)) {
      throw new ComposeError('invalid_attachment', 'Invalid attachment content id', {
        field: `attachments[${i}]`,
      });
    }
    return {
      filename: sanitizeFilename(att.filename),
      contentType: normalizeMimeType(att.mimeType) ?? 'application/octet-stream',
      content: toBuffer(att.content),
      contentDisposition: att.inline ? 'inline' : 'attachment',
      ...(contentId ? { cid: contentId } : {}),
    };
  });

  const composer = new MailComposer({
    from: { name: input.identity.name?.trim() ?? '', address: fromAddress },
    to: recipients.to.map((a) => ({ name: a.name ?? '', address: a.address })),
    cc: recipients.cc.map((a) => ({ name: a.name ?? '', address: a.address })),
    bcc: recipients.bcc.map((a) => ({ name: a.name ?? '', address: a.address })),
    subject,
    text,
    ...(html ? { html } : {}),
    attachments: composerAttachments,
    ...(inReplyTo ? { inReplyTo } : {}),
    ...(references.length > 0 ? { references } : {}),
    messageId,
    date,
    disableFileAccess: true,
    disableUrlAccess: true,
    newline: 'windows',
    baseBoundary: createHash('sha256')
      .update(`${messageId}\n${date.toISOString()}`)
      .digest('hex')
      .slice(0, 24),
  });

  let raw: Buffer;
  try {
    const node = composer.compile();
    node.keepBcc = purpose === 'archive';
    raw = await node.build();
  } catch (error) {
    throw new ComposeError('build_failed', 'Message could not be built', { cause: error });
  }
  if (raw.byteLength > limits.maxMessageBytes)
    throw new ComposeError('too_large', 'Message exceeds the size limit');

  const envelopeTo = [...recipients.to, ...recipients.cc, ...recipients.bcc].map((a) => a.address);
  return {
    raw: new Uint8Array(raw.buffer, raw.byteOffset, raw.byteLength),
    messageId,
    envelope: { from: fromAddress, to: envelopeTo },
  };
}
