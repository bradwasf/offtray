import { createDataset, type DatasetName, type Persona, type SyntheticDataset } from '@shm/testing';
import { MockProvider } from './adapter';
import { type Clock, VirtualClock } from './clock';
import { MockMailServer } from './server';
import type { MailboxModel } from './types';

export interface CreateMockProviderOptions {
  /** Default `demo`. */
  dataset?: DatasetName;
  /** Default `personal`. */
  persona?: Persona;
  /** Default `labels`. */
  model?: MailboxModel;
  seed?: string | number;
  /** Reference instant for the dataset, epoch ms. Required: nothing reads the wall clock implicitly. */
  now: number;
  /** `large` dataset size. */
  count?: number;
  /** `demo` dataset: size of the honest very large attachment. */
  largeAttachmentBytes?: number;
  /** Defaults to a VirtualClock starting at `now`. Pass `systemClock` for a live app. */
  clock?: Clock;
  omitMailboxes?: Array<'archive' | 'junk' | 'trash'>;
  maxLogEntries?: number;
  /** Restore this snapshot right after seeding (demo mode after an app restart). */
  snapshot?: string;
  /** Called after every server state change, e.g. to persist `server.snapshot()`. */
  onChange?: (server: MockMailServer) => void;
  /** Deliver a new synthetic message now and then. Off by default. */
  liveDemo?: false | { meanIntervalMs?: number; maxMessages?: number };
  /** Use a prebuilt dataset instead of generating one. */
  prebuiltDataset?: SyntheticDataset;
}

export interface MockProviderBundle {
  server: MockMailServer;
  provider: MockProvider;
  clock: Clock;
  dataset: SyntheticDataset;
}

/** Seeds a MockMailServer from `@shm/testing` and returns it with an adapter over it. */
export async function createMockProvider(
  options: CreateMockProviderOptions,
): Promise<MockProviderBundle> {
  const dataset =
    options.prebuiltDataset ??
    (await createDataset({
      dataset: options.dataset ?? 'demo',
      persona: options.persona ?? 'personal',
      seed: options.seed,
      now: options.now,
      count: options.count,
      largeAttachmentBytes: options.largeAttachmentBytes,
    }));
  const clock = options.clock ?? new VirtualClock(options.now);
  let server: MockMailServer | null = null;
  const onChange = options.onChange;
  server = new MockMailServer({
    dataset,
    model: options.model ?? 'labels',
    clock,
    omitMailboxes: options.omitMailboxes,
    maxLogEntries: options.maxLogEntries,
    onChange: onChange ? () => server && onChange(server) : undefined,
  });
  if (options.snapshot !== undefined) server.restore(options.snapshot);
  if (options.liveDemo) server.startLiveDemo(options.liveDemo);
  return { server, provider: new MockProvider(server), clock, dataset };
}
