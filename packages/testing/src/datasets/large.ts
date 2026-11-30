/**
 * The `large` dataset: up to 100 000 cheap messages generated on demand from
 * their index. Nothing is held in memory; `message(i)` derives everything from
 * the seed and the index, so iterating the whole set uses constant memory.
 */
import { buildSimpleMessage, makeSnippet } from '../compose';
import { fakePerson, type Person } from '../people';
import { Random, stableHash } from '../random';
import { DAY, MINUTE } from '../time';
import type { Location, SyntheticMessage } from '../types';

export const LARGE_MAX = 100_000;
const BLOCK = 4;

const TOPICS = [
  'quarterly numbers',
  'the offsite',
  'the new office plants',
  'Thursday standup',
  'travel receipts',
  'the reading list',
  'migration notes',
  'the bike shed',
  'holiday rota',
  'kitchen duty',
  'printer on floor two',
  'design tokens',
  'the backlog',
  'onboarding checklist',
  'parking permits',
];
const OPENERS = [
  'Quick note on',
  'Following up on',
  'Thoughts about',
  'Update:',
  'Question about',
  'Notes from',
];
const SENTENCES = [
  'I had a look this morning and it seems fine.',
  'Can we pick this up after lunch?',
  'Nothing urgent, just keeping you in the loop.',
  'The numbers are in the usual place.',
  'I added two comments, both minor.',
  'Let me know if Friday works better.',
  'Thanks for sorting this out so quickly.',
  'I think we can close this one.',
  'Happy to pair on it if that helps.',
  'Updated the doc with the decisions so far.',
];

export interface LargeDatasetSpec {
  seed: string;
  now: number;
  count: number;
  owner: Person;
}

/** Thread layout: indices are grouped in blocks of 4; the first `len` of a block form one thread. */
function threadInfo(seed: string, index: number): { threadStart: number; position: number } {
  const block = Math.floor(index / BLOCK);
  const len = new Random(`${seed}:large-block:${block}`).int(1, BLOCK);
  const pos = index % BLOCK;
  return pos < len
    ? { threadStart: block * BLOCK, position: pos }
    : { threadStart: index, position: 0 };
}

const messageIdFor = (seed: string, index: number) =>
  `<large-${index}-${stableHash(`${seed}:${index}`, 10)}@bulk.example>`;

function locationFor(r: Random): Location {
  const x = r.next();
  if (x < 0.1) return 'inbox';
  if (x < 0.78) return 'archive';
  if (x < 0.9) return 'sent';
  if (x < 0.95) return 'archive';
  if (x < 0.98) return 'trash';
  return 'junk';
}

export function largeMessage(spec: LargeDatasetSpec, index: number): SyntheticMessage {
  const { seed, now, count, owner } = spec;
  const r = new Random(`${seed}:large:${index}`);
  const span = Math.max(DAY, Math.min(3 * 365 * DAY, count * 20 * MINUTE));
  const receivedAt = Math.floor(now - span + (span * (index + 1)) / (count + 1));
  const { threadStart, position } = threadInfo(seed, index);
  const topicRng = new Random(`${seed}:large-topic:${threadStart}`);
  const topic = `${topicRng.pick(OPENERS)} ${topicRng.pick(TOPICS)}`;
  const location = locationFor(r);
  const other = fakePerson(r, r.pick(['example.com', 'example.org', 'bulk.example']));
  const isSent = location === 'sent';
  const from = isSent ? owner : other;
  const to = isSent
    ? [{ name: other.name, address: other.address }]
    : [{ name: owner.name, address: owner.address }];
  const subject = position === 0 ? topic : `Re: ${topic}`;
  const references =
    position === 0
      ? []
      : Array.from({ length: position }, (_, k) => messageIdFor(seed, threadStart + k));
  const inReplyTo = position === 0 ? null : messageIdFor(seed, index - 1);
  const text = `${r.pick(SENTENCES)} ${r.pick(SENTENCES)}\n\n${from.name.split(' ')[0] ?? ''}`;
  const messageId = messageIdFor(seed, index);
  const date = receivedAt - r.int(1, 30) * 1000;
  const build = () =>
    buildSimpleMessage({
      messageId,
      date,
      tzOffsetMinutes: from.tz,
      from: { name: from.name, address: from.address },
      to,
      subject,
      inReplyTo,
      references,
      text,
    });
  // Size is the exact length of the built bytes; building is cheap and not cached.
  const sizeBytes = build().length;
  const labels = location === 'archive' && r.chance(0.08) ? ['label:Bulk'] : [];
  return {
    id: `large-${index}`,
    threadId: `large-thread-${threadStart}`,
    placement: { location, labels },
    flags: {
      seen: location !== 'inbox' || r.chance(0.6),
      flagged: r.chance(0.02),
      answered: false,
      draft: false,
    },
    receivedAt,
    sizeBytes,
    headers: {
      messageId,
      inReplyTo,
      references,
      subject,
      date: Math.floor(date / 1000) * 1000,
      from: [{ name: from.name, address: from.address }],
      to,
      cc: [],
      bcc: [],
      replyTo: [],
    },
    snippet: makeSnippet(text),
    hasAttachments: false,
    tags: ['large'],
    raw: build,
  };
}
