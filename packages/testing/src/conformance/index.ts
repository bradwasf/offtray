/**
 * @offtray/testing/conformance: the ProviderAdapter conformance suite.
 *
 *   import { defineAdapterConformance } from '@offtray/testing/conformance';
 *   defineAdapterConformance('imap-smtp on the fake IMAP server', harness);
 *
 * Importing this entry point imports Vitest; use it from test files only.
 */
export { defineAdapterConformance } from './suite';
export { buildConformanceFixture, conformanceMessage, CONFORMANCE_OWNER } from './fixture';
export type {
  AdapterConformanceHarness,
  ConformanceControl,
  ConformanceFixture,
  ConformanceFixtureMessage,
  ConformanceSubject,
} from './harness';
export { Mirror, runSync, type SyncRun } from './mirror';
