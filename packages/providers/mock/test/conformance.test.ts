import type { ProviderCapabilities } from '@shm/contracts';
import {
  datasetFromMessages,
  labelMailboxes,
  messagesFromRaw,
  SYSTEM_MAILBOXES,
} from '@shm/testing';
import {
  type AdapterConformanceHarness,
  type ConformanceFixture,
  defineAdapterConformance,
} from '@shm/testing/conformance';
import { MockMailServer, MockProvider, VirtualClock } from '../src';
import type { MailboxModel } from '../src/types';

async function mockSubject(
  fixture: ConformanceFixture,
  model: MailboxModel,
  omitMailboxes: Array<'archive' | 'junk' | 'trash'> = [],
) {
  const messages = await messagesFromRaw(
    fixture.messages.map((m, i) => ({
      id: `fixture-${i}`,
      raw: m.raw,
      placement: { location: m.mailbox, labels: [] },
      flags: { seen: m.flags.seen, flagged: m.flags.flagged },
      receivedAt: m.receivedAt,
    })),
  );
  const dataset = datasetFromMessages(
    {
      name: 'custom',
      persona: 'personal',
      seed: 'conformance',
      now: fixture.now,
      owner: fixture.owner,
      identities: [
        {
          key: 'primary',
          ...fixture.identities.confirmed,
          name: fixture.identities.confirmed.name ?? '',
          isDefault: true,
          providerConfirmed: true,
        },
        {
          key: 'unconfirmed',
          ...fixture.identities.unconfirmed,
          name: fixture.identities.unconfirmed.name ?? '',
          isDefault: false,
          providerConfirmed: false,
        },
      ],
      mailboxes: [...SYSTEM_MAILBOXES, ...labelMailboxes([fixture.userMailboxName])],
    },
    messages,
  );
  const server = new MockMailServer({
    dataset,
    model,
    clock: new VirtualClock(fixture.now),
    omitMailboxes,
  });
  const keys = (messageId: string) => server.findKeysByMessageId(messageId);
  return {
    adapter: new MockProvider(server),
    control: {
      deliver: async (raw: Uint8Array) => {
        await server.deliver(raw);
      },
      setFlagsExternally: (
        messageId: string,
        change: { add?: Array<'seen' | 'flagged'>; remove?: Array<'seen' | 'flagged'> },
      ) => {
        server.setFlagsExternally(keys(messageId), change.add ?? [], change.remove ?? []);
        return Promise.resolve();
      },
      removeExternally: (messageId: string) => {
        server.expunge(keys(messageId));
        return Promise.resolve();
      },
      expireCursor: () => {
        server.expireCursors();
        return Promise.resolve();
      },
      resetInbox: () => {
        server.resetMailbox(server.roleKey('inbox') ?? '');
        return Promise.resolve();
      },
      stall: (operation: 'fetchRaw' | 'listMailboxes' | 'mutate') => {
        // An hour on a virtual clock that never advances: the call hangs until aborted.
        server.failures.setLatency(operation, 3_600_000);
        return Promise.resolve(() => server.failures.setLatency(operation, 0));
      },
      sentEnvelopes: () =>
        Promise.resolve(
          server.sentLog.map((s) => ({ messageId: s.messageId, to: [...s.envelope.to] })),
        ),
    },
  };
}

const base: ProviderCapabilities = {
  mailboxModel: 'labels',
  nativeThreads: true,
  archive: true,
  trash: true,
  spam: true,
  move: true,
  copy: false,
  star: true,
  serverDrafts: true,
  serverSearch: false,
  push: true,
  automaticSentCopy: true,
  createMailbox: false,
  sendAs: true,
  incrementalSync: 'history',
};

const features = {
  expireCursor: true,
  stall: true,
  sentEnvelopes: true,
  unconfirmedIdentity: true,
};

const labels: AdapterConformanceHarness = {
  capabilities: base,
  features,
  createAdapter: (fixture) => mockSubject(fixture, 'labels'),
};

const folders: AdapterConformanceHarness = {
  capabilities: {
    ...base,
    mailboxModel: 'folders',
    nativeThreads: false,
    copy: true,
    automaticSentCopy: false,
    incrementalSync: 'uid-poll',
  },
  features: { ...features, resetInbox: true },
  createAdapter: (fixture) => mockSubject(fixture, 'folders'),
};

const foldersWithoutArchive: AdapterConformanceHarness = {
  capabilities: { ...folders.capabilities, archive: false, spam: false },
  features: { ...features, resetInbox: true },
  createAdapter: (fixture) => mockSubject(fixture, 'folders', ['archive', 'junk']),
};

defineAdapterConformance('MockProvider (labels model)', labels);
defineAdapterConformance('MockProvider (folders model)', folders);
defineAdapterConformance(
  'MockProvider (folders model, no Archive or Junk folder)',
  foldersWithoutArchive,
);
