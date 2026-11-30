import type {
  EmailAddress,
  MailboxRole,
  ProviderMessage,
  ProviderMessageFlags,
} from '@offtray/contracts';

export type Persona = 'personal' | 'work';
export type DatasetName = 'demo' | 'empty' | 'large' | 'edge';

/** Where a message lives, independent of the provider's mailbox model. */
export type Location = 'inbox' | 'archive' | 'sent' | 'drafts' | 'junk' | 'trash';

/**
 * A logical mailbox. `id` is either a system location (`inbox`, `archive`,
 * `sent`, `drafts`, `junk`, `trash`) or `label:<path>` for a user label/folder,
 * e.g. `label:House/Renovation`. Providers map these to their own keys.
 */
export interface SyntheticMailbox {
  id: string;
  role: MailboxRole | null;
  name: string;
  /** Hierarchy segments, root first. */
  path: string[];
}

/**
 * Provider-neutral placement. A labels provider gives the message the system
 * label for `location` (none for `archive`) plus every user label. A folders
 * provider files an archived message with user labels into the first label's
 * folder, otherwise into the folder for `location`.
 */
export interface Placement {
  location: Location;
  /** Ids of user mailboxes (`label:...`). */
  labels: string[];
}

export interface SyntheticIdentity {
  key: string;
  name: string;
  address: string;
  isDefault: boolean;
  providerConfirmed: boolean;
}

export type HeaderMetadata = ProviderMessage['headers'];

/** One synthetic message: raw RFC 5322 bytes plus the metadata a provider would report. */
export interface SyntheticMessage {
  /** Stable dataset-scoped identifier, e.g. `demo-personal-017-2`. Not a provider key. */
  id: string;
  /** Conversation the generator intends this message to belong to. */
  threadId: string;
  placement: Placement;
  flags: ProviderMessageFlags;
  /** Provider receive time (INTERNALDATE), epoch ms. */
  receivedAt: number;
  /** Exact length of `raw()`. */
  sizeBytes: number;
  headers: HeaderMetadata;
  snippet: string | null;
  hasAttachments: boolean;
  /** Free-form labels for test lookups, e.g. `newsletter`, `hostile`, `rtl`, `large-attachment`. */
  tags: readonly string[];
  /** The complete message source. Deterministic; may be built on demand (large attachments). */
  raw(): Uint8Array;
}

export interface SyntheticDataset {
  /** `custom` for datasets assembled with `datasetFromMessages`. */
  name: DatasetName | 'custom';
  persona: Persona;
  seed: string;
  now: number;
  owner: EmailAddress;
  identities: SyntheticIdentity[];
  mailboxes: SyntheticMailbox[];
  /** Number of messages. */
  size: number;
  /** Message by index, 0 <= index < size. Cheap and deterministic; large datasets build it on demand. */
  message(index: number): SyntheticMessage;
  /** Lazily iterates every message in index order. */
  messages(): IterableIterator<SyntheticMessage>;
}

export interface DatasetOptions {
  dataset: DatasetName;
  persona?: Persona;
  seed?: string | number;
  /** Reference instant, epoch ms. All timestamps are derived from it. */
  now: number;
  /** `large` only: number of messages (1 to 100 000). Default 10 000. */
  count?: number;
  /**
   * `demo` only: size of the honest "very large attachment". The bytes are
   * generated on demand by `raw()` and never cached. Default 24 MiB.
   */
  largeAttachmentBytes?: number;
}
