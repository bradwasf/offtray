export { createTestPki, type TestCertificateVariant, type TestPki } from './pki';
export {
  DEFAULT_IMAP_CAPABILITIES,
  FakeImapServer,
  startFakeImapServer,
  THROTTLE_LIMIT,
  throttleBackoff,
  type FakeImapServerOptions,
  type FakeTlsConstraints,
  type FakeTlsConfig,
  type ImapCommandLogEntry,
  type ImapFaultAction,
  type ImapFaultRule,
} from './imap/server';
export { FakeMailStore, type FakeFolder, type FakeMessage, type SpecialUse } from './imap/store';
export { decodeMailboxName, encodeMailboxName } from './imap/mutf7';
export {
  FakeSmtpServer,
  startFakeSmtpServer,
  type FakeSmtpServerOptions,
  type FakeSmtpTlsConfig,
  type ReceivedMessage,
  type SmtpFaults,
  type SmtpReply,
} from './smtp/server';
export { syntheticMessage, type SyntheticMessageOptions } from './message';
