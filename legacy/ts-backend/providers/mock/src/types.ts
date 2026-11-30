import type { MailboxRole, ProviderMessageFlags } from '@shm/contracts';
import type { HeaderMetadata } from '@shm/testing';

export type MailboxModel = 'labels' | 'folders';

export interface MailboxState {
  key: string;
  /** Creation order; stable across renames. */
  ord: number;
  kind: 'folder' | 'label';
  role: MailboxRole | null;
  name: string;
  path: string[];
  parentKey: string | null;
  selectable: boolean;
  /** Folders model: UIDVALIDITY-like identity, bumped by a reset. */
  uidValidity: number;
  /** Folders model: UIDVALIDITY of the seeded (dataset) messages. */
  initialUidValidity: number;
  uidNext: number;
  /** Log sequence at which the mailbox was created (0 for seeded mailboxes). */
  createdSeq: number;
  /** Dataset mailbox id (`inbox`, `label:Travel`) when seeded from the dataset. */
  logicalId: string | null;
}

/** Metadata of a message that is not derived from the dataset (delivered, sent, appended). */
export interface ExtraMeta {
  raw: Uint8Array;
  headers: HeaderMetadata;
  snippet: string | null;
  hasAttachments: boolean;
}

export interface RowState {
  /** Stable, monotonically assigned row id. Rows are never reused. */
  row: number;
  key: string;
  /** Dataset index when the content is the seeded message `base`. */
  base: number | null;
  extra: ExtraMeta | null;
  mailboxKeys: string[];
  flags: ProviderMessageFlags;
  receivedAt: number;
  /** Log sequence of the row's creation (0 for seeded rows). */
  createdSeq: number;
  removed: boolean;
  threadKey: string;
  /** Folders model: UID within the folder. */
  uid: number | null;
}

export type LogEntry =
  | { s: number; t: 'add'; row: number }
  | { s: number; t: 'flags'; row: number }
  | { s: number; t: 'labels'; row: number; add: string[]; remove: string[] }
  | { s: number; t: 'remove'; key: string }
  | { s: number; t: 'mailbox'; key: string }
  | { s: number; t: 'mailbox_remove'; key: string }
  | { s: number; t: 'mailbox_reset'; key: string };

export interface SentRecord {
  id: number;
  /** Server clock time of submission. */
  at: number;
  messageId: string;
  envelope: { from: string; to: string[] };
  identityKey: string;
  /** True if the submitted bytes still contained a Bcc header (the engine should have removed it). */
  rawHadBccHeader: boolean;
  /** `ambiguous`: the provider accepted it but the adapter reported `unknown`. */
  outcome: 'accepted' | 'ambiguous';
  raw: Uint8Array;
}

export type FlagName = keyof ProviderMessageFlags;
