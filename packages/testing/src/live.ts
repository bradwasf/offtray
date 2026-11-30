/**
 * Messages for the "live demo": an occasional new arrival that makes the demo
 * inbox feel alive. Deterministic for a given (persona, seed, n, now).
 */
import { composeMessage, type ComposeSpec, headersFromSpec, makeSnippet } from './compose';
import { PERSONAS } from './datasets';
import { templateContacts } from './demo/templates';
import { addr, type Person } from './people';
import { Random, stableHash } from './random';
import { domainOf } from './reserved';
import type { Persona, SyntheticMessage } from './types';

interface LiveTemplate {
  from: string;
  subject: string;
  text: string;
}

const LIVE: Record<Persona, LiveTemplate[]> = {
  personal: [
    {
      from: 'iris',
      subject: 'Coffee tomorrow?',
      text: 'I am near your office tomorrow around eleven. Coffee at the kiosk by the river?\n\nIris',
    },
    {
      from: 'theo',
      subject: 'Found the old photo albums',
      text: 'Mum found the photo albums from the lake house. You in a yellow raincoat, aged six, looking furious. I will bring them on Friday.\n\nTheo',
    },
    {
      from: 'parcel',
      subject: 'Your parcel is out for delivery',
      text: 'Your parcel is out for delivery and should arrive between 13:10 and 14:10.\n\nParcelwren Deliveries',
    },
    {
      from: 'samir',
      subject: 'New problems on the slab wall',
      text: 'They reset the slab wall. There is a purple one you will hate and then love. Thursday?',
    },
    {
      from: 'library',
      subject: 'A hold is ready for pickup',
      text: 'Hello Nora,\n\nAn item you reserved is ready at the Eastgate branch and will be held for seven days.\n\nEastgate Public Library',
    },
    {
      from: 'mum',
      subject: 'The bird feeder is a success',
      text: 'Two blue tits and a robin this morning. Your father is unbearable about it.\n\nLove, Mum',
    },
  ],
  work: [
    {
      from: 'amara',
      subject: 'Staging is green again',
      text: 'The flaky import test was a timezone assumption. Fixed and staging is green. Thanks for the pointer.',
    },
    {
      from: 'kenji',
      subject: 'Lag alert fired (expected)',
      text: 'The new sync-lag alert fired during the rehearsal, as designed. Acknowledged, no action needed.',
    },
    {
      from: 'lucia',
      subject: 'Gwen says thank you',
      text: 'Gwen forwarded a note from their operations team: the preview link saved them a full afternoon. Sharing in case you need a good moment today.',
    },
    {
      from: 'forge',
      subject: '[quillmere/harbor] Review requested: tidy the cutover logs (#506)',
      text: 'Kenji Watanabe requested your review on #506: tidy the cutover logs.\n\nView it on Forgeyard: https://forgeyard.example/quillmere/harbor/pulls/506',
    },
    {
      from: 'rafael',
      subject: 'Banner copy, two options',
      text: 'Two options for the freeze banner:\n\nA) "Edits are paused until 22:00 while we move to the new timetable."\nB) "Back at 22:00: we are moving your timetable."\n\nI lean A.',
    },
    {
      from: 'hannah',
      subject: 'Numbers for Thursday',
      text: 'Ridership for the pilot routes is up 4% week over week. Chart in the doc.',
    },
  ],
};

/** The n-th live-demo arrival for a persona, received at `now`. */
export async function liveDemoMessage(opts: {
  persona: Persona;
  seed: string;
  n: number;
  now: number;
}): Promise<SyntheticMessage> {
  const def = PERSONAS[opts.persona];
  const contacts: Record<string, Person> = { ...templateContacts, ...def.contacts };
  const pool = LIVE[opts.persona];
  const rng = new Random(`${opts.seed}:live:${opts.persona}:${opts.n}`);
  const t = pool[(opts.n + rng.int(0, pool.length - 1)) % pool.length] as LiveTemplate;
  const from = contacts[t.from] ?? def.owner;
  const messageId = `<live-${stableHash(`${opts.seed}:${opts.persona}:${opts.n}`, 16)}@${domainOf(from.address)}>`;
  const spec: ComposeSpec = {
    messageId,
    date: opts.now - rng.int(2, 30) * 1000,
    tzOffsetMinutes: from.tz,
    from: addr(from),
    to: [addr(def.owner)],
    subject: t.subject,
    text: `${t.text}\n`,
  };
  const bytes = await composeMessage(spec);
  return {
    id: `live-${opts.persona}-${opts.n}`,
    threadId: `live-${opts.persona}-${opts.n}`,
    placement: { location: 'inbox', labels: [] },
    flags: { seen: false, flagged: false, answered: false, draft: false },
    receivedAt: opts.now,
    sizeBytes: bytes.length,
    headers: headersFromSpec(spec),
    snippet: makeSnippet(t.text),
    hasAttachments: false,
    tags: ['live'],
    raw: () => bytes.slice(),
  };
}
