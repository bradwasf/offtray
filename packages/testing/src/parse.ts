/**
 * Provider-style metadata derived from raw bytes with postal-mime, the way a
 * real provider reports headers for mail it did not compose itself. Used for
 * edge-case fixtures, delivered mail and the conformance fixture. All values
 * stay untrusted: missing or malformed headers produce empty values, never
 * exceptions.
 */
import PostalMime, { type Address } from 'postal-mime';
import type { EmailAddress } from '@offtray/contracts';
import { makeSnippet } from './compose';
import type { HeaderMetadata } from './types';

export interface ParsedMetadata {
  headers: HeaderMetadata;
  snippet: string;
  hasAttachments: boolean;
}

function flatten(list: Address[] | Address | undefined): EmailAddress[] {
  if (!list) return [];
  const arr = Array.isArray(list) ? list : [list];
  const out: EmailAddress[] = [];
  for (const a of arr) {
    if (a.group) {
      for (const m of a.group) out.push({ name: m.name || null, address: m.address.slice(0, 320) });
    } else {
      out.push({ name: a.name ? a.name.slice(0, 998) : null, address: a.address.slice(0, 320) });
    }
  }
  return out;
}

function splitIds(value: string | undefined): string[] {
  if (!value) return [];
  const bracketed = value.match(/<[^<>]*>/g);
  if (bracketed && bracketed.length > 0) return bracketed;
  return value.split(/\s+/).filter(Boolean);
}

const stripHtml = (html: string) =>
  html
    .replace(/<(script|style)[\s\S]*?<\/\1>/gi, ' ')
    .replace(/<[^>]+>/g, ' ')
    .replace(/&nbsp;/g, ' ')
    .replace(/&amp;/g, '&');

/** Best-effort header extraction when the MIME parser rejects a message outright. */
function fallbackHeaders(raw: Uint8Array): HeaderMetadata {
  const text = Buffer.from(raw.slice(0, 64 * 1024)).toString('latin1');
  const end = text.search(/\r?\n\r?\n/);
  const head = (end < 0 ? text : text.slice(0, end)).replace(/\r?\n[ \t]+/g, ' ');
  const get = (name: string) => {
    const m = new RegExp(`^${name}:[ \\t]*(.*)$`, 'im').exec(head);
    return m?.[1]?.trim();
  };
  const date = get('Date');
  const parsedDate = date ? Date.parse(date) : NaN;
  return {
    messageId: get('Message-ID') ?? null,
    inReplyTo: get('In-Reply-To') ?? null,
    references: splitIds(get('References')),
    subject: get('Subject') ?? '',
    date: Number.isNaN(parsedDate) ? null : parsedDate,
    from: [],
    to: [],
    cc: [],
    bcc: [],
    replyTo: [],
  };
}

export async function parseMetadata(raw: Uint8Array): Promise<ParsedMetadata> {
  try {
    const email = await PostalMime.parse(raw, { attachmentEncoding: 'arraybuffer' });
    const parsedDate = email.date ? Date.parse(email.date) : NaN;
    const text = email.text ?? (email.html ? stripHtml(email.html) : '');
    return {
      headers: {
        messageId: email.messageId ?? null,
        inReplyTo: email.inReplyTo ? (splitIds(email.inReplyTo)[0] ?? null) : null,
        references: splitIds(email.references),
        subject: email.subject ?? '',
        date: Number.isNaN(parsedDate) ? null : parsedDate,
        from: flatten(email.from),
        to: flatten(email.to),
        cc: flatten(email.cc),
        bcc: flatten(email.bcc),
        replyTo: flatten(email.replyTo),
      },
      snippet: makeSnippet(text),
      hasAttachments: email.attachments.some((a) => a.disposition !== 'inline' || !a.contentId),
    };
  } catch {
    return { headers: fallbackHeaders(raw), snippet: '', hasAttachments: false };
  }
}
