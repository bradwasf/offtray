export { openStore, Store, MAIN_DB_FILE, BLOB_DB_FILE } from './store';
export type { OpenStoreOptions, StorageInfo, BackupResult } from './store';
export { openDatabase, hasPlaintextSqliteHeader } from './db';
export type { OpenDatabaseOptions, DatabaseHandle, EncryptionStatus, Sqlite } from './db';
export { migrate, currentSchemaVersion, MIGRATIONS, SCHEMA_VERSION } from './migrations';
export type { Migration, MigrationResult } from './migrations';
export * from './errors';
export { placementForRoles, PLACEMENTS } from './placement';
export type { Placement } from './placement';
export type { BlobId } from './util';
export type { Scope, ListQuery } from './repos/conversations';
export type {
  MessageInput,
  UpsertResult,
  BodyInput,
  StoredBody,
  AttachmentInput,
  StoredAttachment,
} from './repos/messages';
export type { BlobKind, BlobInfo, BlobWriter } from './repos/blobs';
export { BLOB_CHUNK_BYTES } from './repos/blobs';
export type { NewAccount, AccountRecord } from './repos/accounts';
export type { NewDraft, DraftUpdateResult, DraftSyncState, DraftThreading } from './repos/drafts';
export type { PendingMutation, MutationStatus, SendJob } from './repos/queues';
export { toOutboxItem } from './repos/queues';
export type { Snooze } from './repos/snoozes';
export type { StoredSession, SecurityEvent } from './repos/settings';
export type { SyncStatePatch } from './repos/sync';
export type { SearchFilter, SearchOptions, SearchCoverage } from './repos/search';
export { quoteFtsTerm, buildMatchExpression } from './repos/search';
export type { AccountsRepo } from './repos/accounts';
export type { BlobsRepo } from './repos/blobs';
export type { ConversationsRepo } from './repos/conversations';
export type { DraftsRepo } from './repos/drafts';
export type { MailboxesRepo } from './repos/mailboxes';
export type { MessagesRepo } from './repos/messages';
export type { MutationsRepo, OperationsRepo, OutboxRepo } from './repos/queues';
export type { SearchRepo } from './repos/search';
export type { PreferencesRepo, SecurityEventsRepo, SessionsRepo } from './repos/settings';
export type { SnoozesRepo } from './repos/snoozes';
export type { SyncRepo } from './repos/sync';
