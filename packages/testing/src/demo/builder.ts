/**
 * Turns hand-written conversation scripts into composed messages with correct
 * Message-ID / In-Reply-To / References chains, realistic quoting, flags and
 * placement. Every timestamp is relative to the injected `now`.
 */
import type { ProviderMessageFlags } from '@offtray/contracts';
import {
  type AttachmentSpec,
  composeMessage,
  type ComposeSpec,
  headersFromSpec,
  lazyAttachmentMessage,
  makeSnippet,
} from '../compose';
import { addr, type Person } from '../people';
import { Random, stableHash } from '../random';
import { domainOf } from '../reserved';
import { formatHumanDate, parseAge, SECOND } from '../time';
import type { Location, Persona, SyntheticMessage } from '../types';

export type Who = string;

export interface MsgScript {
  from: Who;
  to?: Who[];
  cc?: Who[];
  bcc?: Who[];
  replyTo?: Who[];
  /** Age before `now`, e.g. `2h`, `3d4h`. */
  at: string;
  text: string;
  /** Optional HTML body. When absent, some personal messages get a simple HTML alternative. */
  html?: string;
  subject?: string;
  attachments?: AttachmentSpec[];
  calendar?: { method: string; content: string };
  headers?: Record<string, string>;
  /** Owner draft (lives in Drafts). */
  draft?: boolean;
  /** Quote the previous message below this one. Default: true for replies. */
  quote?: boolean;
  unread?: boolean;
  tags?: string[];
  /** Text direction of the HTML alternative. */
  dir?: 'ltr' | 'rtl';
  /** The honest very large attachment, generated on demand. */
  largeAttachment?: { filename: string; contentType: string; build: (size: number) => Uint8Array };
}

export interface ConvScript {
  key: string;
  subject: string;
  /** Location of incoming messages. Owner messages go to Sent (or Drafts). Default `inbox`. */
  location?: Location;
  /** User label ids without the `label:` prefix, e.g. `Travel`, `House/Renovation`. */
  labels?: string[];
  starred?: boolean;
  /** Leave the newest incoming message unread. */
  unread?: boolean;
  tags?: string[];
  messages: MsgScript[];
}

export interface BuildContext {
  persona: Persona;
  seed: string;
  now: number;
  owner: Person;
  contacts: Readonly<Record<string, Person>>;
  largeAttachmentBytes: number;
}

function resolve(ctx: BuildContext, who: Who): Person {
  if (who === 'me') return ctx.owner;
  const p = ctx.contacts[who];
  if (!p) throw new Error(`demo script references unknown contact "${who}"`);
  return p;
}

const escapeHtml = (s: string) =>
  s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;');

function textToHtml(text: string, quoted: string | null, dir: 'ltr' | 'rtl'): string {
  const paras = text
    .split(/\n{2,}/)
    .map((p) => `<p>${escapeHtml(p).replace(/\n/g, '<br>')}</p>`)
    .join('\n');
  const quote = quoted
    ? `\n<blockquote style="margin:0 0 0 .8ex;border-left:1px solid #ccc;padding-left:1ex">${escapeHtml(
        quoted,
      ).replace(/\n/g, '<br>')}</blockquote>`
    : '';
  return `<div dir="${dir}" style="font-family:sans-serif;font-size:14px;line-height:1.5">\n${paras}${quote}\n</div>`;
}

interface Built {
  person: Person;
  messageId: string;
  references: string[];
  date: number;
  text: string;
}

export async function buildConversations(
  ctx: BuildContext,
  scripts: readonly ConvScript[],
): Promise<SyntheticMessage[]> {
  const out: SyntheticMessage[] = [];
  const seenKeys = new Set<string>();
  for (const conv of scripts) {
    if (seenKeys.has(conv.key)) throw new Error(`duplicate demo conversation key ${conv.key}`);
    seenKeys.add(conv.key);
    const threadId = `demo-${ctx.persona}-${conv.key}`;
    const rng = new Random(`${ctx.seed}:${threadId}`);
    const built: Built[] = [];
    const lastIncoming = conv.messages.map((m) => m.from !== 'me').lastIndexOf(true);
    const lastOwner = conv.messages.map((m) => m.from === 'me' && !m.draft).lastIndexOf(true);
    for (let i = 0; i < conv.messages.length; i++) {
      const m = conv.messages[i] as MsgScript;
      const prev = built[i - 1];
      const from = resolve(ctx, m.from);
      const isOwner = m.from === 'me';
      const toWho = m.to ?? (prev ? (isOwner ? [prevSender(conv, i)] : ['me']) : ['me']);
      // Keep each conversation strictly chronological and never in the future.
      const jittered = ctx.now - parseAge(m.at) - rng.int(0, 59) * SECOND;
      const date = Math.min(
        ctx.now - 60 * SECOND,
        prev ? Math.max(jittered, prev.date + 30 * SECOND) : jittered,
      );
      const subject = m.subject ?? (i === 0 ? conv.subject : `Re: ${conv.subject}`);
      const messageId = `<${stableHash(`${ctx.seed}:${threadId}:${i}`, 24)}@${domainOf(from.address) || 'mail.example'}>`;
      const references = prev ? [...prev.references, prev.messageId].slice(-20) : [];
      const quoteIt = prev !== undefined && (m.quote ?? true);
      const quotedBody = quoteIt
        ? prev.text
            .split('\n')
            .slice(0, 14)
            .map((l) => (l ? `> ${l}` : '>'))
            .join('\n')
        : null;
      const attribution = quoteIt
        ? `On ${formatHumanDate(prev.date, from.tz)}, ${prev.person.name} wrote:`
        : null;
      const text =
        quoteIt && quotedBody !== null
          ? `${m.text}\n\n${attribution}\n${quotedBody}\n`
          : `${m.text}\n`;
      const wantsHtml = m.html !== undefined || m.dir === 'rtl' || rng.chance(0.5);
      const html =
        m.html ??
        (wantsHtml
          ? textToHtml(m.text, quoteIt ? `${attribution}\n${prev.text}` : null, m.dir ?? 'ltr')
          : undefined);

      const spec: ComposeSpec = {
        messageId,
        date,
        tzOffsetMinutes: from.tz,
        from: addr(from),
        to: toWho.map((w) => addr(resolve(ctx, w))),
        cc: m.cc?.map((w) => addr(resolve(ctx, w))),
        bcc: m.bcc?.map((w) => addr(resolve(ctx, w))),
        replyTo: m.replyTo?.map((w) => addr(resolve(ctx, w))),
        subject,
        inReplyTo: prev?.messageId ?? null,
        references,
        text,
        html,
        attachments: m.attachments,
        calendar: m.calendar,
        headers: m.headers,
        // The owner's own copies keep Bcc, as Sent copies do.
        keepBcc: isOwner && (m.bcc?.length ?? 0) > 0,
      };

      const location: Location = isOwner
        ? m.draft
          ? 'drafts'
          : 'sent'
        : (conv.location ?? 'inbox');
      const flags: ProviderMessageFlags = {
        seen: isOwner || !(m.unread ?? (conv.unread === true && i === lastIncoming)),
        flagged:
          conv.starred === true &&
          i === (lastIncoming >= 0 ? lastIncoming : conv.messages.length - 1),
        answered: !isOwner && lastOwner > i,
        draft: m.draft === true,
      };
      const receivedAt = isOwner ? date : Math.min(ctx.now, date + rng.int(2, 40) * SECOND);
      const tags = [...(conv.tags ?? []), ...(m.tags ?? [])];
      const id = `${threadId}-${i}`;
      const placement = { location, labels: (conv.labels ?? []).map((l) => `label:${l}`) };

      let raw: () => Uint8Array;
      let sizeBytes: number;
      if (m.largeAttachment) {
        const large = m.largeAttachment;
        const lazy = lazyAttachmentMessage(
          {
            messageId,
            date,
            tzOffsetMinutes: from.tz,
            from: addr(from),
            to: spec.to ?? [],
            cc: spec.cc,
            subject,
            inReplyTo: spec.inReplyTo,
            references,
            text,
          },
          {
            filename: large.filename,
            contentType: large.contentType,
            size: ctx.largeAttachmentBytes,
            bytes: () => large.build(ctx.largeAttachmentBytes),
          },
        );
        raw = lazy.raw;
        sizeBytes = lazy.sizeBytes;
        tags.push('large-attachment');
      } else {
        const bytes = await composeMessage(spec);
        raw = () => bytes.slice();
        sizeBytes = bytes.length;
      }

      out.push({
        id,
        threadId,
        placement,
        flags,
        receivedAt,
        sizeBytes,
        headers: headersFromSpec(spec),
        snippet: makeSnippet(text),
        hasAttachments:
          (m.attachments ?? []).some((a) => a.cid === undefined) ||
          m.calendar !== undefined ||
          m.largeAttachment !== undefined,
        tags,
        raw,
      });
      built.push({ person: from, messageId, references, date, text: m.text });
    }
  }
  return out;
}

function prevSender(conv: ConvScript, i: number): Who {
  for (let j = i - 1; j >= 0; j--) {
    const f = conv.messages[j]?.from;
    if (f !== undefined && f !== 'me') return f;
  }
  throw new Error(`demo conversation ${conv.key}: owner reply at ${i} has no recipient`);
}
