/**
 * MIME parsing on top of postal-mime, with limits, typed errors and
 * normalization of every hostile header.
 */
import type { EmailAddress } from '@shm/contracts';
import PostalMime, { addressParser, type Attachment, type Email } from 'postal-mime';
import { MailParseError } from '../errors';
import { CONTROL_CHARS, cleanDisplayText, hasControlChars, truncateChars } from '../util/text';
import { classifyAttachment, normalizeMimeType, type AttachmentPreview } from './classify';
import { fallbackFilename, sanitizeFilename } from './filename';
import { resolveMimeLimits, type MimeLimits } from './limits';
import { boundReferences, normalizeMessageId, parseMessageIdList } from './message-id';
import { htmlToText } from './text';

export interface ParsedHeaders {
  from: EmailAddress[];
  sender: EmailAddress | null;
  to: EmailAddress[];
  cc: EmailAddress[];
  bcc: EmailAddress[];
  replyTo: EmailAddress[];
  /** Decoded subject, controls replaced by spaces. Empty string when absent. */
  subject: string;
  /** Date header as epoch ms when it parses to a plausible instant, else null. */
  date: number | null;
  /** First valid Message-ID in canonical `<left@right>` form, else null. */
  messageId: string | null;
  /** True when several Message-ID headers with different values were present. */
  messageIdConflict: boolean;
  inReplyTo: string | null;
  /** Valid msg-ids, de-duplicated, bounded to root + most recent ancestors. */
  references: string[];
  /** Delivered-To values (one per hop, in header order). */
  deliveredTo: string[];
  xOriginalTo: string[];
  envelopeTo: string[];
}

export interface ParsedAttachment {
  /** Positional reference, stable for the same raw bytes and parser version. */
  partRef: string;
  /** Safe display/download name. */
  filename: string;
  /** Decoded name as sent (RFC 2047/2231 decoded). Untrusted; never use as a path. */
  originalFilename: string | null;
  /** Normalized declared media type (`application/octet-stream` when invalid). */
  mimeType: string;
  sizeBytes: number;
  /** Content-ID without angle brackets, when syntactically sane. */
  contentId: string | null;
  inline: boolean;
  /** Preview class derived from the declared type and magic bytes. */
  preview: AttachmentPreview;
  content: Uint8Array;
}

export interface ParsedMessage {
  headers: ParsedHeaders;
  /** Top-level header block as text, for the "raw headers" view. Untrusted; display escaped. */
  rawHeaders: string;
  /** Best plain-text body: the text part, or text derived from the HTML part. */
  text: string | null;
  /** True when `text` was derived from the HTML body. */
  textFromHtml: boolean;
  /** Original, unsanitized HTML body. Never render it without `sanitizeEmailHtml`. */
  html: string | null;
  attachments: ParsedAttachment[];
  sizeBytes: number;
  truncated: {
    text: boolean;
    html: boolean;
    attachments: boolean;
    rawHeaders: boolean;
    addresses: boolean;
  };
}

export interface ParseOptions {
  limits?: Partial<MimeLimits>;
  /** Clock for the time budget (ms). Injected for tests. */
  now?: () => number;
}

const MIN_PLAUSIBLE_DATE = Date.UTC(1900, 0, 1);
const MAX_PLAUSIBLE_DATE = Date.UTC(2200, 0, 1);

function headerValues(email: Email, key: string): string[] {
  return email.headers.filter((h) => h.key === key).map((h) => h.value);
}

function toEmailAddresses(
  values: string[],
  max: number,
  flag: { truncated: boolean },
): EmailAddress[] {
  const out: EmailAddress[] = [];
  for (const value of values) {
    let parsed: ReturnType<typeof addressParser>;
    try {
      parsed = addressParser(truncateChars(value, 200_000), { flatten: true });
    } catch {
      continue;
    }
    for (const entry of parsed) {
      if (entry.group !== undefined || typeof entry.address !== 'string') continue;
      const address = entry.address.replace(CONTROL_CHARS, '').replace(/\s+/g, '').trim();
      if (address.length === 0 || address.length > 320) continue;
      if (out.length >= max) {
        flag.truncated = true;
        return out;
      }
      const name = cleanDisplayText(entry.name ?? '', 998);
      out.push({ name: name.length > 0 ? name : null, address });
    }
  }
  return out;
}

function parseDate(value: string | undefined): number | null {
  if (!value) return null;
  const ms = Date.parse(truncateChars(value, 256));
  if (!Number.isFinite(ms) || ms < MIN_PLAUSIBLE_DATE || ms > MAX_PLAUSIBLE_DATE) return null;
  return ms;
}

function extractRawHeaders(
  raw: Uint8Array,
  maxBytes: number,
): { text: string; truncated: boolean } {
  const limit = Math.min(raw.length, maxBytes + 4);
  let end = -1;
  for (let i = 0; i < limit; i += 1) {
    if (raw[i] === 0x0a) {
      if (raw[i + 1] === 0x0a) {
        end = i;
        break;
      }
      if (raw[i + 1] === 0x0d && raw[i + 2] === 0x0a) {
        end = i;
        break;
      }
    }
  }
  let truncated = false;
  if (end < 0) {
    end = Math.min(raw.length, maxBytes);
    truncated = raw.length > maxBytes;
  } else if (end > maxBytes) {
    end = maxBytes;
    truncated = true;
  }
  const text = new TextDecoder('utf-8', { fatal: false })
    .decode(raw.subarray(0, end))
    .replace(/\0/g, '\ufffd')
    .replace(/\r?\n$/, '');
  return { text, truncated };
}

function normalizeContentId(value: string | undefined): string | null {
  if (!value) return null;
  const inner = value.trim().replace(/^<|>$/g, '').trim();
  if (inner.length === 0 || inner.length > 998 || /[\s<>]/.test(inner) || hasControlChars(inner)) {
    return null;
  }
  return inner;
}

function toBytes(content: Attachment['content']): Uint8Array {
  if (content instanceof Uint8Array) return content;
  if (content instanceof ArrayBuffer) return new Uint8Array(content);
  return new TextEncoder().encode(content);
}

const POSTAL_CODES: Record<string, { code: MailParseError['code']; message: string }> = {
  EMAXNESTINGDEPTH: { code: 'nesting_too_deep', message: 'MIME nesting exceeds the limit' },
  EMAXHEADERSIZE: { code: 'headers_too_large', message: 'Header size exceeds the limit' },
  EMAXPARTCOUNT: { code: 'too_many_parts', message: 'MIME part count exceeds the limit' },
  EMAXFORWARDEDADDRESSES: {
    code: 'too_many_addresses',
    message: 'Forwarded message address count exceeds the limit',
  },
  EINVALIDINPUT: { code: 'invalid_input', message: 'Unsupported raw message input' },
};

/**
 * Parses a raw RFC 5322 message. Throws only `MailParseError`: for raw size,
 * nesting depth, part count, header size and forwarded-address limits, an
 * exceeded time budget, or input the parser rejects. Body and attachment
 * limits truncate and set the matching `truncated` flag instead.
 */
export async function parseMessage(
  raw: Uint8Array,
  options: ParseOptions = {},
): Promise<ParsedMessage> {
  const limits = resolveMimeLimits(options.limits);
  const now = options.now ?? Date.now;
  const started = now();
  const checkBudget = (): void => {
    if (now() - started > limits.timeBudgetMs) {
      throw new MailParseError('time_budget_exceeded', 'Message parsing exceeded its time budget');
    }
  };
  if (!(raw instanceof Uint8Array)) {
    throw new MailParseError('invalid_input', 'Raw message must be a Uint8Array');
  }
  if (raw.length > limits.maxRawBytes) {
    throw new MailParseError('too_large', 'Raw message exceeds the size limit');
  }

  let email: Email;
  try {
    email = await PostalMime.parse(raw, {
      attachmentEncoding: 'arraybuffer',
      maxNestingDepth: limits.maxNestingDepth,
      maxHeadersSize: limits.maxHeaderBytes,
      maxPartCount: limits.maxParts,
      maxRfc822NestingDepth: limits.maxRfc822Depth,
      maxForwardedAddresses: limits.maxForwardedAddresses,
    });
  } catch (error) {
    const code = (error as { code?: unknown } | null)?.code;
    const mapped = typeof code === 'string' ? POSTAL_CODES[code] : undefined;
    if (mapped) throw new MailParseError(mapped.code, mapped.message, { cause: error });
    throw new MailParseError('malformed', 'Message could not be parsed', { cause: error });
  }
  checkBudget();

  try {
    return buildParsed(raw, email, limits, checkBudget);
  } catch (error) {
    if (error instanceof MailParseError) throw error;
    throw new MailParseError('malformed', 'Message could not be parsed', { cause: error });
  }
}

function buildParsed(
  raw: Uint8Array,
  email: Email,
  limits: MimeLimits,
  checkBudget: () => void,
): ParsedMessage {
  const addressFlag = { truncated: false };
  const addresses = (key: string): EmailAddress[] =>
    toEmailAddresses(headerValues(email, key), limits.maxAddressesPerField, addressFlag);
  const plainAddresses = (key: string): string[] =>
    toEmailAddresses(headerValues(email, key), limits.maxAddressesPerField, addressFlag).map(
      (a) => a.address,
    );

  const messageIdValues = headerValues(email, 'message-id')
    .map((v) => normalizeMessageId(v))
    .filter((v): v is string => v !== null);
  const messageId = messageIdValues[0] ?? null;
  const referencesRaw = headerValues(email, 'references').join(' ');
  const references = boundReferences(
    parseMessageIdList(referencesRaw).filter((id) => id !== messageId),
    limits.maxReferences,
  );
  const inReplyToCandidates = parseMessageIdList(headerValues(email, 'in-reply-to')[0] ?? '');
  const inReplyTo = inReplyToCandidates.find((id) => id !== messageId) ?? null;

  const subjectRaw = email.subject ?? '';
  const subject = truncateChars(
    subjectRaw.replace(CONTROL_CHARS, ' ').replace(/\s+/g, ' ').trim(),
    2_000,
  );

  const senderList = addresses('sender');
  const headers: ParsedHeaders = {
    from: addresses('from'),
    sender: senderList[0] ?? null,
    to: addresses('to'),
    cc: addresses('cc'),
    bcc: addresses('bcc'),
    replyTo: addresses('reply-to'),
    subject,
    date: parseDate(headerValues(email, 'date')[0]),
    messageId,
    messageIdConflict: new Set(messageIdValues).size > 1,
    inReplyTo,
    references,
    deliveredTo: plainAddresses('delivered-to'),
    xOriginalTo: plainAddresses('x-original-to'),
    envelopeTo: plainAddresses('envelope-to'),
  };

  const rawHeaders = extractRawHeaders(raw, limits.maxHeaderBytes);

  let html: string | null = typeof email.html === 'string' ? email.html : null;
  let htmlTruncated = false;
  if (html !== null && html.length > limits.maxHtmlChars) {
    html = truncateChars(html, limits.maxHtmlChars);
    htmlTruncated = true;
  }

  let text: string | null = typeof email.text === 'string' ? email.text : null;
  let textFromHtml = false;
  if ((text === null || text.trim().length === 0) && html !== null) {
    text = htmlToText(html, { maxLength: limits.maxTextChars });
    textFromHtml = true;
  }
  let textTruncated = false;
  if (text !== null && text.length > limits.maxTextChars) {
    text = truncateChars(text, limits.maxTextChars);
    textTruncated = true;
  }
  if (text !== null) text = text.replace(/\0/g, '\ufffd');
  checkBudget();

  const attachments: ParsedAttachment[] = [];
  let attachmentsTruncated = false;
  email.attachments.forEach((att, index) => {
    if (attachments.length >= limits.maxAttachments) {
      attachmentsTruncated = true;
      return;
    }
    const content = toBytes(att.content);
    const mimeType = normalizeMimeType(att.mimeType) ?? 'application/octet-stream';
    const originalFilename =
      typeof att.filename === 'string' && att.filename.length > 0
        ? truncateChars(att.filename, 1024)
        : null;
    const contentId = normalizeContentId(att.contentId);
    attachments.push({
      partRef: `p${index}`,
      filename: sanitizeFilename(originalFilename, { fallback: fallbackFilename(mimeType) }),
      originalFilename,
      mimeType,
      sizeBytes: content.byteLength,
      contentId,
      inline: att.disposition === 'inline' || att.related === true,
      preview: classifyAttachment({ mimeType, content }),
      content,
    });
  });
  checkBudget();

  return {
    headers,
    rawHeaders: rawHeaders.text,
    text,
    textFromHtml,
    html,
    attachments,
    sizeBytes: raw.byteLength,
    truncated: {
      text: textTruncated,
      html: htmlTruncated,
      attachments: attachmentsTruncated,
      rawHeaders: rawHeaders.truncated,
      addresses: addressFlag.truncated,
    },
  };
}
