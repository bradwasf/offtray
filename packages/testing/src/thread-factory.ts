/**
 * Generic thread factory: composes a conversation with a correct
 * Message-ID / In-Reply-To / References chain. Use it in tests that need a
 * specific shape of conversation without the demo copy.
 */
import type { EmailAddress, ProviderMessageFlags } from '@offtray/contracts';
import {
  type AttachmentSpec,
  composeMessage,
  type ComposeSpec,
  headersFromSpec,
  makeSnippet,
} from './compose';
import { stableHash } from './random';
import { domainOf } from './reserved';
import type { Placement, SyntheticMessage } from './types';

export interface ThreadMessageSpec {
  from: EmailAddress;
  to: EmailAddress[];
  cc?: EmailAddress[];
  /** Date header and receive time, epoch ms. */
  at: number;
  text: string;
  html?: string;
  attachments?: AttachmentSpec[];
  placement?: Placement;
  flags?: Partial<ProviderMessageFlags>;
}

export interface ThreadSpec {
  /** Stable id; message ids become `${id}-${index}`. */
  id: string;
  subject: string;
  messages: ThreadMessageSpec[];
  /** Default placement for every message. */
  placement?: Placement;
  tags?: string[];
}

export async function buildThread(spec: ThreadSpec): Promise<SyntheticMessage[]> {
  const out: SyntheticMessage[] = [];
  let prevId: string | null = null;
  let refs: string[] = [];
  for (let i = 0; i < spec.messages.length; i++) {
    const m = spec.messages[i] as ThreadMessageSpec;
    const messageId = `<${stableHash(`thread:${spec.id}:${i}`, 20)}@${domainOf(m.from.address) || 'mail.example'}>`;
    const compose: ComposeSpec = {
      messageId,
      date: m.at,
      from: m.from,
      to: m.to,
      cc: m.cc,
      subject: i === 0 ? spec.subject : `Re: ${spec.subject}`,
      inReplyTo: prevId,
      references: refs,
      text: m.text,
      html: m.html,
      attachments: m.attachments,
    };
    const bytes = await composeMessage(compose);
    out.push({
      id: `${spec.id}-${i}`,
      threadId: spec.id,
      placement: m.placement ?? spec.placement ?? { location: 'inbox', labels: [] },
      flags: { seen: true, flagged: false, answered: false, draft: false, ...m.flags },
      receivedAt: m.at,
      sizeBytes: bytes.length,
      headers: headersFromSpec(compose),
      snippet: makeSnippet(m.text),
      hasAttachments: (m.attachments ?? []).some((a) => a.cid === undefined),
      tags: spec.tags ?? [],
      raw: () => bytes.slice(),
    });
    refs = [...refs, messageId];
    prevId = messageId;
  }
  return out;
}
