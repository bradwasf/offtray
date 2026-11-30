export {
  createImapSmtpAdapter,
  mapCapabilities,
  PRIMARY_IDENTITY_KEY,
  type ImapSmtpAdapter,
} from './adapter';
export {
  DEFAULT_TIMEOUTS,
  ImapSmtpConfig,
  type ImapSmtpConfigInput,
  type ImapSmtpCredentials,
  type ImapSmtpRuntimeOptions,
  type Timeouts,
} from './config';
export {
  checkPort,
  classifyAddress,
  isAddressAllowed,
  normalizeHost,
  resolveEndpoint,
  type AddressClass,
  type EndpointPolicyOptions,
  type EndpointRole,
  type HostResolver,
  type ResolvedAddress,
  type ValidatedEndpoint,
} from './endpoint-policy';
export { mailboxKey, mailboxPath, messageKey, parseMessageKey, type MessageLocation } from './keys';
export {
  CUSTOM_PRESET_ID,
  IMAP_SMTP_PRESETS,
  isPublicPreset,
  presetBehaviour,
  presetById,
  type PresetBehaviour,
} from './presets';
export { assignRoles, FALLBACK_NAMES } from './roles';
export { testImapSmtpConnection, type TestConnectionOptions } from './test-connection';
export {
  describeTlsSocket,
  providerTlsOptions,
  TLS_CIPHERS,
  TLS_KEY_EXCHANGE_GROUPS,
  TLS_MAX_VERSION,
  TLS_MIN_VERSION,
  type TlsPolicyInput,
} from './tls-policy';
