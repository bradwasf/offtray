import { chmodSync, closeSync, existsSync, openSync, readdirSync, statSync } from 'node:fs';
import { join, resolve } from 'node:path';
import { Ctx } from './context';
import {
  type DatabaseHandle,
  type EncryptionStatus,
  ensurePrivateDir,
  hasPlaintextSqliteHeader,
  openDatabase,
} from './db';
import { EncryptionNotActiveError, StorageValidationError } from './errors';
import { type Migration, migrate, MIGRATIONS, type MigrationResult } from './migrations';
import { AccountsRepo } from './repos/accounts';
import { BlobsRepo } from './repos/blobs';
import { ConversationsRepo } from './repos/conversations';
import { DraftsRepo } from './repos/drafts';
import { MailboxesRepo } from './repos/mailboxes';
import { MessagesRepo } from './repos/messages';
import { MutationsRepo, OperationsRepo, OutboxRepo } from './repos/queues';
import { SearchRepo } from './repos/search';
import { PreferencesRepo, SecurityEventsRepo, SessionsRepo } from './repos/settings';
import { SnoozesRepo } from './repos/snoozes';
import { SyncRepo } from './repos/sync';

export const MAIN_DB_FILE = 'mail.db';
export const BLOB_DB_FILE = 'blobs.db';

export interface OpenStoreOptions {
  /** Per-install data directory. Created with mode 0700. */
  dataDir: string;
  /** 256-bit random database key (from the Keychain / init message). */
  key: Buffer;
  /** Injectable clock (epoch ms). */
  clock?: () => number;
  busyTimeoutMs?: number;
  /** For tests only: a different migration list. */
  migrations?: readonly Migration[];
}

export interface StorageInfo {
  encrypted: true;
  cipher: string;
  detail: string;
  schemaVersion: number;
}

export interface BackupResult {
  directory: string;
  files: string[];
  bytes: number;
}

/**
 * The storage handle. One instance owns one SQLite connection (with the blob
 * database attached). Repositories are synchronous; never hold a transaction
 * across an `await`.
 */
export class Store {
  readonly #handle: DatabaseHandle;
  readonly #ctx: Ctx;
  readonly dataDir: string;
  readonly migration: MigrationResult;

  readonly blobs: BlobsRepo;
  readonly conversations: ConversationsRepo;
  readonly messages: MessagesRepo;
  readonly mailboxes: MailboxesRepo;
  readonly sync: SyncRepo;
  readonly accounts: AccountsRepo;
  readonly drafts: DraftsRepo;
  readonly mutations: MutationsRepo;
  readonly operations: OperationsRepo;
  readonly outbox: OutboxRepo;
  readonly snoozes: SnoozesRepo;
  readonly sessions: SessionsRepo;
  readonly preferences: PreferencesRepo;
  readonly securityEvents: SecurityEventsRepo;
  readonly search: SearchRepo;

  private constructor(
    handle: DatabaseHandle,
    dataDir: string,
    clock: () => number,
    migration: MigrationResult,
  ) {
    this.#handle = handle;
    this.dataDir = dataDir;
    this.migration = migration;
    const ctx = new Ctx(handle.db, clock);
    this.#ctx = ctx;
    this.blobs = new BlobsRepo(ctx);
    this.conversations = new ConversationsRepo(ctx);
    ctx.setFlushHandler((ids) => this.conversations.recompute(ids));
    this.messages = new MessagesRepo(ctx, this.conversations, this.blobs);
    this.mailboxes = new MailboxesRepo(ctx, this.messages);
    this.sync = new SyncRepo(ctx);
    this.accounts = new AccountsRepo(ctx, this.sync, this.blobs);
    this.drafts = new DraftsRepo(ctx, this.blobs);
    this.mutations = new MutationsRepo(ctx);
    this.operations = new OperationsRepo(ctx);
    this.outbox = new OutboxRepo(ctx);
    this.snoozes = new SnoozesRepo(ctx, this.conversations);
    this.sessions = new SessionsRepo(ctx);
    this.preferences = new PreferencesRepo(ctx);
    this.securityEvents = new SecurityEventsRepo(ctx);
    this.search = new SearchRepo(ctx, this.messages);
  }

  /** Open (creating if needed) the encrypted store in `dataDir` and migrate it to the current schema. */
  static open(options: OpenStoreOptions): Store {
    const dataDir = resolve(options.dataDir);
    ensurePrivateDir(dataDir);
    const clock = options.clock ?? Date.now;
    const handle = openDatabase({
      path: join(dataDir, MAIN_DB_FILE),
      blobPath: join(dataDir, BLOB_DB_FILE),
      key: options.key,
      busyTimeoutMs: options.busyTimeoutMs,
    });
    try {
      const migration = migrate(handle.db, {
        migrations: options.migrations ?? MIGRATIONS,
        now: clock,
      });
      return new Store(handle, dataDir, clock, migration);
    } catch (e) {
      handle.db.close();
      throw e;
    }
  }

  /** Encryption verified at open plus schema version, for `ServerStatus.storage`. */
  info(): StorageInfo {
    const enc: EncryptionStatus = this.#handle.encryption;
    return {
      encrypted: enc.encrypted,
      cipher: enc.cipher,
      detail: enc.detail,
      schemaVersion: this.migration.to,
    };
  }

  /**
   * Run `fn` in one transaction (BEGIN IMMEDIATE; nested calls use savepoints).
   * Conversation aggregates touched inside are recomputed before COMMIT. `fn`
   * must be synchronous.
   */
  transaction<T>(fn: () => T): T {
    return this.#ctx.tx(fn);
  }

  /** WAL checkpoint of both databases. */
  checkpoint(mode: 'PASSIVE' | 'FULL' | 'RESTART' | 'TRUNCATE' = 'TRUNCATE'): void {
    const m = (
      { PASSIVE: 'PASSIVE', FULL: 'FULL', RESTART: 'RESTART', TRUNCATE: 'TRUNCATE' } as const
    )[mode];
    this.#handle.db.pragma(`main.wal_checkpoint(${m})`);
    this.#handle.db.pragma(`blobs.wal_checkpoint(${m})`);
  }

  /** Rebuild both database files to reclaim space (also wipes free pages). Blocks writers while it runs. */
  vacuum(): void {
    this.#handle.db.exec('VACUUM main');
    this.#handle.db.exec('VACUUM blobs');
    this.checkpoint('TRUNCATE');
  }

  /**
   * Consistent, encrypted snapshot into an empty or new directory (mode 0700,
   * files 0600), via `VACUUM ... INTO` — SQLite's transactional online snapshot.
   * The snapshot is encrypted with the same key and cipher (verified: no
   * plaintext header). Never a raw file copy.
   *
   * Why not the C backup API: better-sqlite3's `backup()` opens the destination
   * without a key and SQLite3MultipleCiphers refuses to back up an encrypted
   * database into it. The two files are snapshotted one after the other: the
   * blob snapshot is taken second so that every blob referenced by the main
   * snapshot is present (it may contain a few extra, unreferenced blobs).
   */
  backup(directory: string): BackupResult {
    const dir = resolve(directory);
    ensurePrivateDir(dir);
    if (readdirSync(dir).length > 0)
      throw new StorageValidationError('backup directory must be empty');
    const files: string[] = [];
    let bytes = 0;
    for (const [schema, file] of [
      ['main', MAIN_DB_FILE],
      ['blobs', BLOB_DB_FILE],
    ] as const) {
      const target = join(dir, file);
      if (existsSync(target)) throw new StorageValidationError('backup target exists');
      closeSync(openSync(target, 'wx', 0o600));
      this.#handle.db.prepare(`VACUUM ${schema} INTO ?`).run(target);
      chmodSync(target, 0o600);
      if (hasPlaintextSqliteHeader(target) || statSync(target).size < 16) {
        throw new EncryptionNotActiveError(`backup ${schema} snapshot is not encrypted`);
      }
      files.push(target);
      bytes += statSync(target).size;
    }
    return { directory: dir, files, bytes };
  }

  close(): void {
    if (this.#handle.db.open) {
      try {
        this.checkpoint('TRUNCATE');
      } finally {
        this.#handle.db.close();
      }
    }
  }
}

/** Convenience alias of `Store.open`. */
export function openStore(options: OpenStoreOptions): Store {
  return Store.open(options);
}
