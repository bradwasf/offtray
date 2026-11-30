import type { ProviderMessage, ProviderMessageFlags } from '@shm/contracts';
import { parseMessage, type ParseOptions, type ParsedMessage } from './parse';
import { makeSnippet } from './text';

export interface ProviderMessageEnvelope {
  key: string;
  threadKey: string | null;
  mailboxKeys: string[];
  flags: ProviderMessageFlags;
  /** Provider receive time (INTERNALDATE), epoch ms. */
  receivedAt: number;
  /** Provider-reported size; defaults to the raw length. */
  sizeBytes?: number;
}

/** Header part of a `ProviderMessage` from an already parsed message. */
export function providerHeadersFromParsed(parsed: ParsedMessage): ProviderMessage['headers'] {
  const h = parsed.headers;
  return {
    messageId: h.messageId,
    inReplyTo: h.inReplyTo,
    references: [...h.references],
    subject: h.subject,
    date: h.date,
    from: h.from.map((a) => ({ ...a })),
    to: h.to.map((a) => ({ ...a })),
    cc: h.cc.map((a) => ({ ...a })),
    bcc: h.bcc.map((a) => ({ ...a })),
    replyTo: h.replyTo.map((a) => ({ ...a })),
  };
}

/**
 * Builds a `ProviderMessage` from raw RFC 5322 bytes plus provider metadata.
 * Shared by adapters (that fetch raw source) and tests. The snippet is derived
 * from the parsed body; `hasAttachments` counts non-inline attachments.
 */
export async function extractProviderMessage(
  raw: Uint8Array,
  envelope: ProviderMessageEnvelope,
  options: ParseOptions = {},
): Promise<ProviderMessage> {
  const parsed = await parseMessage(raw, options);
  return {
    key: envelope.key,
    threadKey: envelope.threadKey,
    mailboxKeys: [...envelope.mailboxKeys],
    flags: { ...envelope.flags },
    receivedAt: envelope.receivedAt,
    sizeBytes: envelope.sizeBytes ?? raw.byteLength,
    headers: providerHeadersFromParsed(parsed),
    snippet: makeSnippet({ text: parsed.text, html: parsed.html }),
    hasAttachments: parsed.attachments.some((a) => !a.inline),
  };
}
