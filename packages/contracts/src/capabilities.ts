import { z } from 'zod';

export const ProviderKind = z.enum(['mock', 'imap-smtp', 'gmail', 'microsoft-graph']);
export type ProviderKind = z.infer<typeof ProviderKind>;

/**
 * What a connected account can actually do. The UI must consult these flags
 * instead of assuming every provider behaves like Gmail.
 */
export const ProviderCapabilities = z.object({
  /** `labels`: many-to-many membership (Gmail). `folders`: a message copy lives in exactly one mailbox (IMAP, Graph). */
  mailboxModel: z.enum(['folders', 'labels']),
  /** Provider exposes native conversation identifiers; otherwise threading is computed from RFC 5322 headers. */
  nativeThreads: z.boolean(),
  archive: z.boolean(),
  trash: z.boolean(),
  spam: z.boolean(),
  move: z.boolean(),
  copy: z.boolean(),
  star: z.boolean(),
  /** Drafts are stored with the provider and visible in other clients. */
  serverDrafts: z.boolean(),
  /** Queries can be delegated to the provider (the query then leaves the host). */
  serverSearch: z.boolean(),
  /** The provider can notify of changes without polling (IMAP IDLE and similar). */
  push: z.boolean(),
  /** The provider saves a Sent copy on its own; the adapter must not append another. */
  automaticSentCopy: z.boolean(),
  createMailbox: z.boolean(),
  /** Supports sending as provider-confirmed alternative identities. */
  sendAs: z.boolean(),
  incrementalSync: z.enum(['history', 'delta', 'condstore', 'uid-poll', 'none']),
});
export type ProviderCapabilities = z.infer<typeof ProviderCapabilities>;

/** Honest support status. A hostname in a dropdown is not "supported". */
export const SupportStatus = z.enum([
  'live-tested',
  'fixture-tested',
  'implemented',
  'planned',
  'unsupported',
]);
export type SupportStatus = z.infer<typeof SupportStatus>;

export const TransportSecurity = z.enum(['tls', 'starttls']);
export type TransportSecurity = z.infer<typeof TransportSecurity>;

export const ServerEndpoint = z.object({
  host: z.string().min(1).max(253),
  port: z.number().int().min(1).max(65535),
  /** `tls` is implicit TLS; `starttls` is mandatory STARTTLS. There is no plaintext option. */
  security: TransportSecurity,
});
export type ServerEndpoint = z.infer<typeof ServerEndpoint>;

export const AuthMethod = z.enum(['app-password', 'password', 'oauth2']);
export type AuthMethod = z.infer<typeof AuthMethod>;

export const ProviderPreset = z.object({
  id: z.string().regex(/^[a-z0-9-]+$/),
  name: z.string(),
  provider: ProviderKind,
  status: SupportStatus,
  /** Mail domains that select this preset during onboarding. */
  domains: z.array(z.string()),
  imap: ServerEndpoint.nullable(),
  smtp: ServerEndpoint.nullable(),
  authMethods: z.array(AuthMethod),
  /** Official provider help page for creating credentials. */
  helpUrl: z.string().url().nullable(),
  /** Short, factual setup guidance and known limits. */
  notes: z.array(z.string()),
  /** True only when the provider documents that it saves SMTP submissions to Sent itself. */
  automaticSentCopy: z.boolean(),
});
export type ProviderPreset = z.infer<typeof ProviderPreset>;

/** Negotiated transport security of a provider connection, for diagnostics. */
export const TlsInfo = z.object({
  protocol: z.string(),
  cipher: z.string(),
  /** Key-exchange group, e.g. `X25519MLKEM768`. Null when the runtime cannot report it. */
  keyExchangeGroup: z.string().nullable(),
  /** True when a hybrid post-quantum key exchange was negotiated. */
  postQuantum: z.boolean(),
});
export type TlsInfo = z.infer<typeof TlsInfo>;
