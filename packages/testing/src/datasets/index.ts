/**
 * Dataset entry point: `createDataset({ dataset, persona, seed, now })`.
 *
 * - `demo`:  the curated, believable demo inbox for each persona.
 * - `empty`: mailboxes and identities only.
 * - `large`: up to 100 000 cheap messages, generated on demand.
 * - `edge`:  edge-case, hostile-HTML and prompt-injection fixtures as mail.
 */
import type { ProviderMessageFlags } from '@offtray/contracts';
import { buildConversations } from '../demo/builder';
import { personalPersona } from '../demo/personal';
import type { PersonaDefinition } from '../demo/persona';
import { templateContacts } from '../demo/templates';
import { workPersona } from '../demo/work';
import { edgeCaseFixtures } from '../fixtures/edge';
import { hostileHtmlFixtures } from '../fixtures/hostile';
import { promptInjectionFixtures } from '../fixtures/injection';
import type { MailFixture } from '../fixtures/types';
import { parseMetadata } from '../parse';
import { Random } from '../random';
import { assignThreadIds } from '../threads';
import type {
  DatasetOptions,
  Persona,
  Placement,
  SyntheticDataset,
  SyntheticIdentity,
  SyntheticMailbox,
  SyntheticMessage,
} from '../types';
import { LARGE_MAX, largeMessage } from './large';

export const DEFAULT_SEED = 'offtray-demo-v1';
export const DEFAULT_LARGE_COUNT = 10_000;
export const DEFAULT_LARGE_ATTACHMENT_BYTES = 24 * 1024 * 1024;

/** System mailboxes every dataset has. Providers decide how (or whether) to expose each one. */
export const SYSTEM_MAILBOXES: readonly SyntheticMailbox[] = [
  { id: 'inbox', role: 'inbox', name: 'Inbox', path: ['Inbox'] },
  { id: 'archive', role: 'archive', name: 'Archive', path: ['Archive'] },
  { id: 'sent', role: 'sent', name: 'Sent', path: ['Sent'] },
  { id: 'drafts', role: 'drafts', name: 'Drafts', path: ['Drafts'] },
  { id: 'junk', role: 'junk', name: 'Junk', path: ['Junk'] },
  { id: 'trash', role: 'trash', name: 'Trash', path: ['Trash'] },
];

export const PERSONAS: Readonly<Record<Persona, PersonaDefinition>> = {
  personal: personalPersona,
  work: workPersona,
};

export function labelMailboxes(paths: readonly string[]): SyntheticMailbox[] {
  return paths.map((p) => {
    const path = p.split('/');
    return { id: `label:${p}`, role: null, name: path[path.length - 1] ?? p, path };
  });
}

function makeDataset(
  base: Omit<SyntheticDataset, 'message' | 'messages' | 'size'>,
  size: number,
  get: (i: number) => SyntheticMessage,
): SyntheticDataset {
  const message = (i: number) => {
    if (!Number.isInteger(i) || i < 0 || i >= size)
      throw new RangeError(`message index ${i} out of range`);
    return get(i);
  };
  return {
    ...base,
    size,
    message,
    *messages() {
      for (let i = 0; i < size; i++) yield get(i);
    },
  };
}

/** A dataset over an explicit list of messages (sorted by receive time). */
export function datasetFromMessages(
  base: Omit<SyntheticDataset, 'message' | 'messages' | 'size'>,
  messages: readonly SyntheticMessage[],
): SyntheticDataset {
  const sorted = [...messages].sort(
    (a, b) => a.receivedAt - b.receivedAt || (a.id < b.id ? -1 : 1),
  );
  return makeDataset(base, sorted.length, (i) => sorted[i] as SyntheticMessage);
}

export interface RawMessageInput {
  id: string;
  raw: Uint8Array;
  placement: Placement;
  flags?: Partial<ProviderMessageFlags>;
  receivedAt: number;
  tags?: string[];
}

/** Builds SyntheticMessages from raw bytes, deriving metadata with postal-mime the way a provider would. */
export async function messagesFromRaw(
  inputs: readonly RawMessageInput[],
): Promise<SyntheticMessage[]> {
  const parsed = await Promise.all(inputs.map((i) => parseMetadata(i.raw)));
  const withHeaders = inputs.map((input, k) => ({
    input,
    meta: parsed[k] as Awaited<ReturnType<typeof parseMetadata>>,
  }));
  const threads = assignThreadIds(
    withHeaders.map(({ input, meta }) => ({ id: input.id, headers: meta.headers })),
  );
  return withHeaders.map(({ input, meta }) => {
    const bytes = input.raw.slice();
    return {
      id: input.id,
      threadId: threads.get(input.id) ?? input.id,
      placement: input.placement,
      flags: { seen: false, flagged: false, answered: false, draft: false, ...input.flags },
      receivedAt: input.receivedAt,
      sizeBytes: bytes.length,
      headers: meta.headers,
      snippet: meta.snippet,
      hasAttachments: meta.hasAttachments,
      tags: input.tags ?? [],
      raw: () => bytes.slice(),
    };
  });
}

/** Every edge-case, hostile-HTML and prompt-injection fixture. */
export function allFixtures(now: number): MailFixture[] {
  return [
    ...edgeCaseFixtures({ now }),
    ...hostileHtmlFixtures({ now }),
    ...promptInjectionFixtures({ now }),
  ];
}

const EDGE_OWNER = { name: 'Fixture Recipient', address: 'recipient@edge.example' };
const EDGE_IDENTITIES: SyntheticIdentity[] = [
  {
    key: 'id-primary',
    name: EDGE_OWNER.name,
    address: EDGE_OWNER.address,
    isDefault: true,
    providerConfirmed: true,
  },
  {
    key: 'id-unconfirmed',
    name: EDGE_OWNER.name,
    address: 'unconfirmed@edge.example',
    isDefault: false,
    providerConfirmed: false,
  },
];

export async function createDataset(options: DatasetOptions): Promise<SyntheticDataset> {
  const persona = options.persona ?? 'personal';
  const seed = String(options.seed ?? DEFAULT_SEED);
  const now = options.now;
  if (!Number.isFinite(now))
    throw new TypeError('createDataset: `now` must be a finite epoch-ms number');
  const def = PERSONAS[persona];
  const owner = { name: def.owner.name, address: def.owner.address };
  const common = { persona, seed, now, owner, identities: def.identities.map((i) => ({ ...i })) };

  switch (options.dataset) {
    case 'empty':
      return datasetFromMessages(
        {
          ...common,
          name: 'empty',
          mailboxes: [...SYSTEM_MAILBOXES, ...labelMailboxes(def.labels)],
        },
        [],
      );
    case 'demo': {
      const contacts = { ...templateContacts, ...def.contacts };
      const scripts = def.scripts({ now, rng: new Random(`${seed}:${persona}:scripts`) });
      const messages = await buildConversations(
        {
          persona,
          seed,
          now,
          owner: def.owner,
          contacts,
          largeAttachmentBytes: options.largeAttachmentBytes ?? DEFAULT_LARGE_ATTACHMENT_BYTES,
        },
        scripts,
      );
      return datasetFromMessages(
        {
          ...common,
          name: 'demo',
          mailboxes: [...SYSTEM_MAILBOXES, ...labelMailboxes(def.labels)],
        },
        messages,
      );
    }
    case 'large': {
      const count = options.count ?? DEFAULT_LARGE_COUNT;
      if (!Number.isInteger(count) || count < 1 || count > LARGE_MAX) {
        throw new RangeError(`large dataset count must be an integer in 1..${LARGE_MAX}`);
      }
      const spec = { seed, now, count, owner: def.owner };
      return makeDataset(
        { ...common, name: 'large', mailboxes: [...SYSTEM_MAILBOXES, ...labelMailboxes(['Bulk'])] },
        count,
        (i) => largeMessage(spec, i),
      );
    }
    case 'edge': {
      const fixtures = allFixtures(now);
      const messages = await messagesFromRaw(
        fixtures.map((f) => ({
          id: f.id,
          raw: f.raw,
          placement: { location: 'inbox', labels: [] },
          receivedAt: f.receivedAt,
          tags: f.tags,
        })),
      );
      return datasetFromMessages(
        {
          name: 'edge',
          persona,
          seed,
          now,
          owner: EDGE_OWNER,
          identities: EDGE_IDENTITIES.map((i) => ({ ...i })),
          mailboxes: [...SYSTEM_MAILBOXES],
        },
        messages,
      );
    }
    default: {
      const never: never = options.dataset;
      throw new TypeError(`unknown dataset ${String(never)}`);
    }
  }
}
