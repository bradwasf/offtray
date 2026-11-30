import type { EmailAddress } from '@shm/contracts';
import { htmlToText } from '../mime/text';
import { escapeHtml, truncateChars } from '../util/text';
import { sanitizeComposeHtml, sanitizeEmailHtml } from './email';

export interface QuoteSource {
  from: EmailAddress | null;
  /** Date header (epoch ms) or null. */
  date: number | null;
  subject: string;
  to: EmailAddress[];
  cc: EmailAddress[];
  text: string | null;
  /** Original (unsanitized) HTML. It is sanitized here; remote images never survive. */
  html: string | null;
}

export interface QuoteOptions {
  kind: 'reply' | 'forward';
  /** IANA timezone for the attribution date. Invalid values fall back to UTC. */
  timezone: string;
  /** BCP 47 locale for the attribution date. Default `en-US`. */
  locale?: string;
  /** Cap on the quoted text in characters. Default 500,000. */
  maxQuotedChars?: number;
}

export interface QuotedContent {
  text: string;
  /** Safe HTML within the compose allowlist (no images, no remote resources). */
  html: string;
}

export function formatAddress(address: EmailAddress | null): string {
  if (!address) return 'Unknown sender';
  return address.name ? `${address.name} <${address.address}>` : address.address;
}

function formatDate(date: number | null, timezone: string, locale: string): string | null {
  if (date === null || !Number.isFinite(date)) return null;
  const options: Intl.DateTimeFormatOptions = {
    dateStyle: 'medium',
    timeStyle: 'short',
    timeZone: timezone,
  };
  try {
    return new Intl.DateTimeFormat(locale, options).format(date);
  } catch {
    return new Intl.DateTimeFormat('en-US', { ...options, timeZone: 'UTC' }).format(date);
  }
}

function textToHtml(text: string): string {
  return text
    .split('\n')
    .map((line) => escapeHtml(line))
    .join('<br>');
}

/**
 * Produces the quoted part of a reply or forward, as plain text and as safe
 * HTML. The source HTML is first sanitized for reading with remote images
 * disabled and no inline images, then narrowed to the compose allowlist, so a
 * quote can never carry an image, a tracking pixel or any resource reference.
 */
export function quoteForReply(source: QuoteSource, options: QuoteOptions): QuotedContent {
  const locale = options.locale ?? 'en-US';
  const max = options.maxQuotedChars ?? 500_000;
  const bodyText = truncateChars(
    source.text ?? (source.html ? htmlToText(source.html, { maxLength: max }) : ''),
    max,
  ).replace(/\r\n?/g, '\n');
  const bodyHtml = source.html
    ? sanitizeComposeHtml(
        sanitizeEmailHtml(source.html, { allowRemoteImages: false, inlineImages: new Map() }).html,
      )
    : textToHtml(bodyText);
  const date = formatDate(source.date, options.timezone, locale);
  const from = formatAddress(source.from);

  if (options.kind === 'forward') {
    const lines = ['---------- Forwarded message ---------', `From: ${from}`];
    if (date) lines.push(`Date: ${date}`);
    lines.push(`Subject: ${source.subject}`);
    if (source.to.length > 0) lines.push(`To: ${source.to.map(formatAddress).join(', ')}`);
    if (source.cc.length > 0) lines.push(`Cc: ${source.cc.map(formatAddress).join(', ')}`);
    const header = lines.join('\n');
    return {
      text: `${header}\n\n${bodyText}`,
      html: sanitizeComposeHtml(`<div>${textToHtml(header)}</div><br><div>${bodyHtml}</div>`),
    };
  }

  const attribution = date ? `On ${date}, ${from} wrote:` : `${from} wrote:`;
  const quotedText = bodyText
    .split('\n')
    .map((line) => (line.length > 0 ? `> ${line}` : '>'))
    .join('\n');
  return {
    text: `${attribution}\n${quotedText}`,
    html: sanitizeComposeHtml(
      `<div>${escapeHtml(attribution)}</div><blockquote>${bodyHtml}</blockquote>`,
    ),
  };
}
