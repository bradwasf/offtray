/**
 * @shm/provider-mock: a faithful, deterministic in-memory mail provider for
 * demo mode and tests. No network access, ever.
 */
export { MockProvider } from './adapter';
export {
  type Clock,
  flushMicrotasks,
  sleep,
  systemClock,
  type TimerHandle,
  VirtualClock,
} from './clock';
export { decodeCursor, encodeCursor } from './cursor';
export {
  FailureInjector,
  type FailureRule,
  type PartialMutationFailure,
  type ProviderOperation,
} from './failures';
export {
  createMockProvider,
  type CreateMockProviderOptions,
  type MockProviderBundle,
} from './factory';
export {
  type DeliverInput,
  type DeliverOptions,
  MockMailServer,
  type MockServerOptions,
} from './server';
export type { LogEntry, MailboxModel, MailboxState, RowState, SentRecord } from './types';
