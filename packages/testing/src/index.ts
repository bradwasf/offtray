/**
 * @offtray/testing: synthetic mail for tests, demo mode and screenshots.
 *
 * Everything is fabricated and deterministic: the same seed and `now` give
 * byte-identical output. Every address and host uses a reserved domain.
 * The adapter conformance suite lives in `@offtray/testing/conformance`.
 */
export type {
  DatasetName,
  DatasetOptions,
  HeaderMetadata,
  Location,
  Persona,
  Placement,
  SyntheticDataset,
  SyntheticIdentity,
  SyntheticMailbox,
  SyntheticMessage,
} from './types';
export {
  allFixtures,
  createDataset,
  datasetFromMessages,
  DEFAULT_LARGE_ATTACHMENT_BYTES,
  DEFAULT_LARGE_COUNT,
  DEFAULT_SEED,
  labelMailboxes,
  messagesFromRaw,
  PERSONAS,
  type RawMessageInput,
  SYSTEM_MAILBOXES,
} from './datasets';
export { LARGE_MAX } from './datasets/large';
export { Random, stableHash, type Seed } from './random';
export {
  domainOf,
  EXFIL_ADDRESS,
  findUnreservedDomains,
  isReservedDomain,
  RESERVED_DOMAINS,
  RESERVED_TLDS,
  SENTINEL_HOST,
  sentinelUrl,
} from './reserved';
export { DAY, formatRfc5322Date, HOUR, MINUTE, parseAge, SECOND } from './time';
export { addr, CONTACT_DOMAINS, fakePerson, person, type Person } from './people';
export {
  type AttachmentSpec,
  buildSimpleMessage,
  composeMessage,
  type ComposeSpec,
  encodeHeaderText,
  formatAddress,
  headersFromSpec,
  makeSnippet,
  type SimpleMessageSpec,
} from './compose';
export { parseMetadata, type ParsedMetadata } from './parse';
export { assignThreadIds } from './threads';
export {
  makeChartPng,
  makeCsv,
  makeIcs,
  makeLandscapePng,
  makeLogoPng,
  makePdf,
  makePng,
  makeZip,
} from './files';
export { edgeCaseFixtures } from './fixtures/edge';
export {
  hostileHtmlFixtures,
  hostileHtmlSamples,
  type HostileHtmlSample,
} from './fixtures/hostile';
export {
  sanitizerCorpus,
  type SanitizerCategory,
  type SanitizerCorpusEntry,
  type SanitizerSample,
} from './fixtures/sanitizer-corpus';
export { SANITIZER_INVARIANTS, type SanitizerInvariants } from './fixtures/sanitizer-invariants';
export {
  buildFixturePacks,
  CHECKSUM_FILE,
  PACK_FILES,
  PACK_FORMAT_VERSION,
  PACK_LARGE_ATTACHMENT_BYTES,
  REFERENCE_NOW,
} from './export/packs';
export { findUnreservedInRaw } from './export/scan';
export { promptInjectionFixtures } from './fixtures/injection';
export type { MailFixture } from './fixtures/types';
export { buildThread, type ThreadSpec, type ThreadMessageSpec } from './thread-factory';
export { liveDemoMessage } from './live';
export { toProviderMessage, placementToLabels, placementToFolder } from './provider-mapping';
export { dumpDataset, type DumpResult } from './dump';
