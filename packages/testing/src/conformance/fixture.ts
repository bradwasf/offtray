import type { EmailAddress } from '@offtray/contracts';
import { composeMessage } from '../compose';
import { stableHash } from '../random';
import { DAY, HOUR, MINUTE } from '../time';
import type { ConformanceFixture, ConformanceFixtureMessage } from './harness';

export const CONFORMANCE_OWNER: EmailAddress = {
  name: 'Conformance Owner',
  address: 'owner@conformance.example',
};
const CORRESPONDENT: EmailAddress = { name: 'Rowan Testbed', address: 'rowan@conformance.example' };

let counter = 0;

/** A fresh, unique raw message for delivery or sending in a test. */
export async function conformanceMessage(opts: {
  now: number;
  subject?: string;
  from?: EmailAddress;
  to?: EmailAddress[];
  label?: string;
}): Promise<{ raw: Uint8Array; messageId: string }> {
  counter++;
  const messageId = `<conf-${stableHash(`${opts.label ?? 'msg'}:${counter}:${opts.now}`, 16)}@conformance.example>`;
  const raw = await composeMessage({
    messageId,
    date: opts.now,
    from: opts.from ?? CORRESPONDENT,
    to: opts.to ?? [CONFORMANCE_OWNER],
    subject: opts.subject ?? `Conformance message ${counter}`,
    text: `Synthetic conformance message ${counter}.\n`,
  });
  return { raw, messageId };
}

/**
 * The fixed starting mailbox for the conformance suite: 14 inbox messages
 * (a three-message thread among them, some unread, two flagged), six archived
 * and three sent.
 */
export async function buildConformanceFixture(now: number): Promise<ConformanceFixture> {
  const messages: ConformanceFixtureMessage[] = [];
  const add = async (
    i: number,
    mailbox: ConformanceFixtureMessage['mailbox'],
    flags: ConformanceFixtureMessage['flags'],
    thread?: { parent: string | null; refs: string[] },
  ) => {
    const messageId = `<fixture-${i}@conformance.example>`;
    const receivedAt = now - (30 - i) * 7 * HOUR - DAY;
    const fromOwner = mailbox === 'sent';
    const raw = await composeMessage({
      messageId,
      date: receivedAt - MINUTE,
      from: fromOwner ? CONFORMANCE_OWNER : CORRESPONDENT,
      to: [fromOwner ? CORRESPONDENT : CONFORMANCE_OWNER],
      subject: thread?.parent
        ? 'Re: Fixture thread'
        : thread
          ? 'Fixture thread'
          : `Fixture message ${i}`,
      inReplyTo: thread?.parent ?? null,
      references: thread?.refs ?? [],
      text: `Fixture message ${i} for the adapter conformance suite.\n`,
    });
    messages.push({ messageId, raw, mailbox, flags, receivedAt });
    return messageId;
  };
  for (let i = 0; i < 6; i++) await add(i, 'archive', { seen: true, flagged: i === 2 });
  for (let i = 6; i < 9; i++) await add(i, 'sent', { seen: true, flagged: false });
  const root = await add(9, 'inbox', { seen: true, flagged: false }, { parent: null, refs: [] });
  const reply = await add(
    10,
    'inbox',
    { seen: true, flagged: false },
    { parent: root, refs: [root] },
  );
  await add(11, 'inbox', { seen: false, flagged: false }, { parent: reply, refs: [root, reply] });
  for (let i = 12; i < 23; i++) await add(i, 'inbox', { seen: i % 3 !== 0, flagged: i === 15 });
  return {
    now,
    owner: CONFORMANCE_OWNER,
    messages,
    userMailboxName: 'Conformance Projects',
    identities: {
      confirmed: CONFORMANCE_OWNER,
      unconfirmed: { name: 'Unconfirmed Alias', address: 'alias@unconfirmed.example' },
    },
  };
}
