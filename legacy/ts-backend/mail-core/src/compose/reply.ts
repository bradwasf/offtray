/**
 * Prefills reply, reply-all and forward drafts from a parsed message.
 */
import type { EmailAddress } from '@shm/contracts';
import { boundReferences } from '../mime/message-id';
import type { ParsedAttachment, ParsedHeaders, ParsedMessage } from '../mime/parse';
import { quoteForReply, type QuotedContent } from '../sanitize/quote';
import { forwardSubject, replySubject } from './subject';

export type ReplyKind = 'reply' | 'reply_all' | 'forward';

/** The parts of a parsed message a reply needs. `ParsedMessage` satisfies it. */
export interface ReplySource {
  headers: Pick<
    ParsedHeaders,
    | 'from'
    | 'to'
    | 'cc'
    | 'replyTo'
    | 'subject'
    | 'messageId'
    | 'references'
    | 'date'
    | 'deliveredTo'
    | 'xOriginalTo'
    | 'envelopeTo'
  >;
  text: string | null;
  html: string | null;
  attachments?: ReadonlyArray<
    Pick<ParsedAttachment, 'partRef' | 'filename' | 'mimeType' | 'sizeBytes' | 'inline'>
  >;
}

export interface ReplyIdentity {
  id: string;
  address: string;
  name: string | null;
  isDefault: boolean;
}

export interface ReplyOptions {
  /** IANA timezone for the quote attribution. Default UTC. */
  timezone?: string;
  locale?: string;
  /** References kept (root + most recent). Default 50. */
  maxReferences?: number;
}

export interface ReplyDraft {
  kind: ReplyKind;
  /** Identity to send from, or null when the account has none. */
  identityId: string | null;
  to: EmailAddress[];
  cc: EmailAddress[];
  bcc: EmailAddress[];
  subject: string;
  inReplyTo: string | null;
  references: string[];
  quoted: QuotedContent;
  /** For forwards: non-inline attachments of the source to carry over (by partRef). */
  forwardAttachments: string[];
}

const lower = (s: string): string => s.trim().toLowerCase();

function dedupe(list: readonly EmailAddress[], exclude: Set<string>): EmailAddress[] {
  const out: EmailAddress[] = [];
  for (const a of list) {
    const key = lower(a.address);
    if (key.length === 0 || exclude.has(key)) continue;
    exclude.add(key);
    out.push({ name: a.name, address: a.address.trim() });
  }
  return out;
}

/**
 * Chooses the identity to reply from: the first of Delivered-To, X-Original-To,
 * Envelope-To, To and Cc that is one of the account's identities, else the
 * default identity, else the first one.
 */
export function chooseReplyIdentity(
  source: ReplySource,
  identities: readonly ReplyIdentity[],
): ReplyIdentity | null {
  if (identities.length === 0) return null;
  const byAddress = new Map(identities.map((i) => [lower(i.address), i]));
  const h = source.headers;
  const candidates = [
    ...h.deliveredTo,
    ...h.xOriginalTo,
    ...h.envelopeTo,
    ...h.to.map((a) => a.address),
    ...h.cc.map((a) => a.address),
  ];
  for (const candidate of candidates) {
    const match = byAddress.get(lower(candidate));
    if (match) return match;
  }
  return identities.find((i) => i.isDefault) ?? identities[0]!;
}

/**
 * Builds the prefilled draft for a reply, reply-all or forward.
 * - Reply goes to Reply-To when present, else From. Replying to a message the
 *   owner sent goes to that message's original recipients.
 * - Reply-all adds the original To and Cc, never includes any of the owner's
 *   own addresses, and de-duplicates (To wins over Cc).
 * - Subjects get `Re:`/`Fwd:` without stacking localized prefixes.
 * - In-Reply-To/References follow RFC 5322 for replies. Forwards carry no
 *   thread headers, so ids of mail the new recipients never saw are not leaked.
 * - Quotes are safe HTML (no images or remote references) and plain text.
 */
export function buildReplyDraft(
  source: ReplySource | ParsedMessage,
  kind: ReplyKind,
  identities: readonly ReplyIdentity[],
  options: ReplyOptions = {},
): ReplyDraft {
  const h = source.headers;
  const identity = chooseReplyIdentity(source, identities);
  const own = new Set(identities.map((i) => lower(i.address)));
  const fromOwner = h.from.some((a) => own.has(lower(a.address)));

  let to: EmailAddress[] = [];
  let cc: EmailAddress[] = [];
  if (kind !== 'forward') {
    const primary = fromOwner ? h.to : h.replyTo.length > 0 ? h.replyTo : h.from;
    if (kind === 'reply') {
      const exclude = fromOwner ? new Set(own) : new Set<string>();
      to = dedupe(primary, exclude);
      if (to.length === 0) to = dedupe(h.from.length > 0 ? h.from : primary, new Set());
    } else {
      const exclude = new Set(own);
      to = dedupe(fromOwner ? h.to : [...primary, ...h.to], exclude);
      cc = dedupe(h.cc, exclude);
      if (to.length === 0 && cc.length === 0) {
        // Note to self: reply to the sender even though it is the owner.
        to = dedupe(h.from.length > 0 ? h.from : primary, new Set());
      } else if (to.length === 0) {
        to = cc;
        cc = [];
      }
    }
  }

  const maxRefs = Math.max(1, options.maxReferences ?? 50);
  let inReplyTo: string | null = null;
  let references: string[] = [];
  if (kind !== 'forward' && h.messageId) {
    inReplyTo = h.messageId;
    references = boundReferences(
      [...h.references.filter((r) => r !== h.messageId), h.messageId],
      maxRefs,
    );
  } else if (kind !== 'forward') {
    references = boundReferences([...h.references], maxRefs);
  }

  const quoted = quoteForReply(
    {
      from: h.from[0] ?? null,
      date: h.date,
      subject: h.subject,
      to: h.to,
      cc: h.cc,
      text: source.text,
      html: source.html,
    },
    {
      kind: kind === 'forward' ? 'forward' : 'reply',
      timezone: options.timezone ?? 'UTC',
      ...(options.locale ? { locale: options.locale } : {}),
    },
  );

  return {
    kind,
    identityId: identity?.id ?? null,
    to,
    cc,
    bcc: [],
    subject: kind === 'forward' ? forwardSubject(h.subject) : replySubject(h.subject),
    inReplyTo,
    references,
    quoted,
    forwardAttachments:
      kind === 'forward'
        ? (source.attachments ?? []).filter((a) => !a.inline).map((a) => a.partRef)
        : [],
  };
}
