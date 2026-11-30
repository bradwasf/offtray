/**
 * Conversion of imapflow FETCH results to ProviderMessage. Everything from
 * the server is untrusted: values are type-checked and length-bounded here.
 */
import type {
  FetchMessageObject,
  FetchQueryObject,
  MessageAddressObject,
  MessageStructureObject,
} from 'imapflow';
import type { EmailAddress, ProviderMessage, ProviderMessageFlags } from '@shm/contracts';
import { messageKey } from './keys';

/** Metadata only: no body. The header fetch is BODY.PEEK[HEADER.FIELDS (...)]. */
export const METADATA_QUERY: FetchQueryObject = {
  uid: true,
  flags: true,
  envelope: true,
  internalDate: true,
  size: true,
  bodyStructure: true,
  headers: ['references', 'in-reply-to'],
};

export const FLAGS_QUERY: FetchQueryObject = { uid: true, flags: true };

const MAX_REFERENCES = 100;
const MAX_ID = 998;

function clamp(value: unknown, max: number): string | null {
  if (typeof value !== 'string') {
    return null;
  }
  return value.length > max ? value.slice(0, max) : value;
}

export function flagsOf(flags: Set<string> | undefined): ProviderMessageFlags {
  const has = (name: string): boolean => {
    if (!flags) {
      return false;
    }
    for (const f of flags) {
      if (f.toLowerCase() === name) {
        return true;
      }
    }
    return false;
  };
  return {
    seen: has('\\seen'),
    flagged: has('\\flagged'),
    answered: has('\\answered'),
    draft: has('\\draft'),
  };
}

function addresses(list: MessageAddressObject[] | undefined): EmailAddress[] {
  if (!Array.isArray(list)) {
    return [];
  }
  const out: EmailAddress[] = [];
  for (const entry of list.slice(0, 500)) {
    const address = clamp(entry.address, 320);
    if (!address) {
      continue;
    }
    out.push({ name: clamp(entry.name, 998) || null, address });
  }
  return out;
}

function msgIds(value: string): string[] {
  return (value.match(/<[^<>\s]{1,996}>/g) ?? []).slice(0, MAX_REFERENCES);
}

/** Reads header fields from the HEADER.FIELDS fetch result (unfolded). */
export function headerField(headers: Buffer | undefined, name: string): string | null {
  if (!headers) {
    return null;
  }
  const text = headers.toString('latin1').replace(/\r?\n[ \t]+/g, ' ');
  const prefix = name.toLowerCase() + ':';
  for (const line of text.split(/\r?\n/)) {
    if (line.toLowerCase().startsWith(prefix)) {
      return line.slice(prefix.length).trim();
    }
  }
  return null;
}

function hasAttachment(node: MessageStructureObject | undefined, depth = 0): boolean | null {
  if (!node || depth > 20) {
    return null;
  }
  if (typeof node.disposition === 'string' && node.disposition.toLowerCase() === 'attachment') {
    return true;
  }
  if (Array.isArray(node.childNodes) && node.childNodes.length > 0) {
    return node.childNodes.some((child) => hasAttachment(child, depth + 1) === true);
  }
  const type = typeof node.type === 'string' ? node.type.toLowerCase() : '';
  const filename = node.dispositionParameters?.filename ?? node.parameters?.name;
  return (
    !type.startsWith('text/') &&
    !type.startsWith('multipart/') &&
    typeof filename === 'string' &&
    filename !== ''
  );
}

function time(value: unknown): number | null {
  if (value instanceof Date) {
    const ms = value.getTime();
    return Number.isNaN(ms) ? null : ms;
  }
  if (typeof value === 'string') {
    const ms = Date.parse(value);
    return Number.isNaN(ms) ? null : ms;
  }
  return null;
}

export function toProviderMessage(
  path: string,
  mailboxKeyValue: string,
  uidValidity: number,
  msg: FetchMessageObject,
): ProviderMessage {
  const env = msg.envelope;
  const date = time(env?.date);
  const references = msgIds(headerField(msg.headers, 'references') ?? '');
  const inReplyToRaw = env?.inReplyTo ?? headerField(msg.headers, 'in-reply-to') ?? '';
  const inReplyTo = msgIds(typeof inReplyToRaw === 'string' ? inReplyToRaw : '')[0] ?? null;
  return {
    key: messageKey(path, uidValidity, msg.uid),
    threadKey: null,
    mailboxKeys: [mailboxKeyValue],
    flags: flagsOf(msg.flags),
    receivedAt: time(msg.internalDate) ?? date ?? 0,
    sizeBytes: typeof msg.size === 'number' && msg.size >= 0 ? msg.size : 0,
    headers: {
      messageId: clamp(env?.messageId, MAX_ID),
      inReplyTo,
      references,
      subject: clamp(env?.subject, 10_000) ?? '',
      date,
      from: addresses(env?.from),
      to: addresses(env?.to),
      cc: addresses(env?.cc),
      bcc: addresses(env?.bcc),
      replyTo: addresses(env?.replyTo),
    },
    snippet: null,
    hasAttachments: hasAttachment(msg.bodyStructure),
  };
}
