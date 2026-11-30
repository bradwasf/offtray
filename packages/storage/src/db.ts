import { chmodSync, closeSync, existsSync, mkdirSync, openSync, readSync, statSync } from 'node:fs';
import { dirname, join } from 'node:path';
import Database from 'better-sqlite3-multiple-ciphers';
import {
  EncryptionNotActiveError,
  PlaintextDatabaseError,
  StorageValidationError,
  WrongKeyError,
} from './errors';

export type Sqlite = Database.Database;

/** Encryption actually in effect, verified after open. Feeds `ServerStatus.storage`. */
export interface EncryptionStatus {
  encrypted: true;
  /** Cipher scheme name as reported by SQLite3MultipleCiphers. */
  cipher: 'sqlcipher';
  /** Human-readable parameters for diagnostics. */
  detail: string;
}

export interface OpenDatabaseOptions {
  /** Main database file. */
  path: string;
  /** Blob database file, attached as schema `blobs`. Default: `blobs.db` beside `path`. */
  blobPath?: string;
  /** 256-bit random key. Used as a raw SQLCipher key (no passphrase KDF). */
  key: Buffer;
  /** SQLite busy timeout. Default 5000 ms. */
  busyTimeoutMs?: number;
}

export interface DatabaseHandle {
  db: Sqlite;
  encryption: EncryptionStatus;
}

const SQLITE_MAGIC = Buffer.from('SQLite format 3\0', 'latin1');
const HEX_KEY = /^[0-9a-f]{64}$/;

/** Ensure a directory exists with mode 0700 (and tighten it if it already exists). */
export function ensurePrivateDir(dir: string): void {
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const st = statSync(dir);
  if (!st.isDirectory()) throw new StorageValidationError('data directory is not a directory');
  if ((st.mode & 0o077) !== 0) chmodSync(dir, 0o700);
}

function readHeader(path: string): Buffer | null {
  if (!existsSync(path)) return null;
  const fd = openSync(path, 'r');
  try {
    const buf = Buffer.alloc(16);
    const n = readSync(fd, buf, 0, 16, 0);
    return buf.subarray(0, n);
  } finally {
    closeSync(fd);
  }
}

function isPlaintextSqlite(path: string): boolean {
  const h = readHeader(path);
  return h !== null && h.length === 16 && h.equals(SQLITE_MAGIC);
}

/** Create the file 0600 if missing (SQLite then gives -wal/-shm the same mode), or tighten it. */
function prepareFile(path: string): void {
  if (existsSync(path)) {
    chmodSync(path, 0o600);
  } else {
    closeSync(openSync(path, 'wx', 0o600));
  }
  for (const suffix of ['-wal', '-shm']) {
    if (existsSync(path + suffix)) chmodSync(path + suffix, 0o600);
  }
}

function sqliteCode(e: unknown): unknown {
  return typeof e === 'object' && e !== null && 'code' in e ? e.code : undefined;
}

/** What SQLite3MultipleCiphers reports when the key does not decrypt page 1. */
function isNotADatabase(e: unknown): boolean {
  return sqliteCode(e) === 'SQLITE_NOTADB';
}

/** An unkeyed probe of an encrypted file fails with either code. */
function isUnreadable(e: unknown): boolean {
  const code = sqliteCode(e);
  return code === 'SQLITE_NOTADB' || code === 'SQLITE_CORRUPT';
}

/**
 * Open (or create) the encrypted main and blob databases.
 *
 * Cipher configuration (SQLite3MultipleCiphers, verified against its sources):
 *   PRAGMA cipher = 'sqlcipher'; PRAGMA legacy = 4;   SQLCipher v4 format:
 *     AES-256-CBC per page, HMAC-SHA512 per page, 4096-byte pages, 16-byte salt
 *   PRAGMA key = "x'<64 hex>'"                          raw 256-bit key, KDF bypassed
 * The key literal only ever contains hex digits generated here from a Buffer.
 *
 * Refuses plaintext files, rejects a wrong key with `WrongKeyError`, then
 * verifies that the files on disk really are encrypted (no SQLite magic, and an
 * unkeyed connection cannot read them).
 */
export function openDatabase(options: OpenDatabaseOptions): DatabaseHandle {
  const { key } = options;
  if (!Buffer.isBuffer(key) || key.length !== 32) {
    throw new StorageValidationError('database key must be a 32-byte Buffer');
  }
  if (key.every((b) => b === 0)) throw new StorageValidationError('database key must be random');
  const hex = key.toString('hex');
  if (!HEX_KEY.test(hex)) throw new StorageValidationError('database key encoding failed');
  const keyLiteral = `x'${hex}'`;
  const blobPath = options.blobPath ?? join(dirname(options.path), 'blobs.db');

  ensurePrivateDir(dirname(options.path));
  ensurePrivateDir(dirname(blobPath));
  for (const [file, which] of [
    [options.path, 'main'],
    [blobPath, 'blobs'],
  ] as const) {
    if (isPlaintextSqlite(file)) throw new PlaintextDatabaseError(which);
    prepareFile(file);
  }

  const db = new Database(options.path, {
    fileMustExist: true,
    timeout: options.busyTimeoutMs ?? 5000,
  });
  try {
    db.pragma(`cipher = 'sqlcipher'`);
    db.pragma('legacy = 4');
    db.pragma(`key = "${keyLiteral}"`);
    try {
      db.prepare('SELECT count(*) FROM main.sqlite_master').get();
    } catch (e) {
      if (isNotADatabase(e)) throw new WrongKeyError('main', { cause: e });
      throw e;
    }
    db.prepare('ATTACH DATABASE ? AS blobs KEY ?').run(blobPath, keyLiteral);
    try {
      db.prepare('SELECT count(*) FROM blobs.sqlite_master').get();
    } catch (e) {
      if (isNotADatabase(e)) throw new WrongKeyError('blobs', { cause: e });
      throw e;
    }

    for (const schema of ['main', 'blobs'] as const) {
      const mode = db.pragma(`${schema}.journal_mode = WAL`, { simple: true });
      if (mode !== 'wal') throw new EncryptionNotActiveError(`${schema} could not enter WAL mode`);
      // FULL: every commit is fsynced. The outbox relies on a committed `sending`
      // state surviving power loss so an uncertain send is never repeated.
      db.pragma(`${schema}.synchronous = FULL`);
    }
    db.pragma('main.secure_delete = ON');
    db.pragma('blobs.secure_delete = FAST');
    db.pragma('foreign_keys = ON');
    // Temporary tables and sort spills stay in memory: SQLite temp files are not encrypted.
    db.pragma('temp_store = MEMORY');
    db.pragma('trusted_schema = OFF');

    // Make sure both files hold at least one page, then push it into the main files.
    db.exec(`CREATE TABLE IF NOT EXISTS main.storage_info (k TEXT PRIMARY KEY, v TEXT NOT NULL) STRICT;
             CREATE TABLE IF NOT EXISTS blobs.storage_info (k TEXT PRIMARY KEY, v TEXT NOT NULL) STRICT;`);
    db.prepare(
      `INSERT OR IGNORE INTO main.storage_info (k, v) VALUES ('format', 'shm-main')`,
    ).run();
    db.prepare(
      `INSERT OR IGNORE INTO blobs.storage_info (k, v) VALUES ('format', 'shm-blobs')`,
    ).run();
    db.pragma('main.wal_checkpoint(TRUNCATE)');
    db.pragma('blobs.wal_checkpoint(TRUNCATE)');

    const encryption = verifyEncryption(db, options.path, blobPath);
    return { db, encryption };
  } catch (e) {
    db.close();
    throw e;
  }
}

function verifyEncryption(db: Sqlite, mainPath: string, blobPath: string): EncryptionStatus {
  for (const schema of ['main', 'blobs'] as const) {
    const cipher = db.pragma(`${schema}.cipher`, { simple: true });
    if (cipher !== 'sqlcipher')
      throw new EncryptionNotActiveError(`${schema} cipher is ${String(cipher)}`);
    if (String(db.pragma(`${schema}.hmac_use`, { simple: true })) !== '1') {
      throw new EncryptionNotActiveError(`${schema} page HMAC is disabled`);
    }
  }
  for (const [path, which] of [
    [mainPath, 'main'],
    [blobPath, 'blobs'],
  ] as const) {
    const header = readHeader(path);
    if (!header || header.length < 16) throw new EncryptionNotActiveError(`${which} file is empty`);
    if (header.equals(SQLITE_MAGIC))
      throw new EncryptionNotActiveError(`${which} file is plaintext`);
    // An unkeyed connection must not be able to read the schema.
    const probe = new Database(path, { readonly: true, fileMustExist: true });
    try {
      probe.prepare('SELECT count(*) FROM sqlite_master').get();
      throw new EncryptionNotActiveError(`${which} file is readable without the key`);
    } catch (e) {
      if (!isUnreadable(e)) throw e;
    } finally {
      probe.close();
    }
  }
  return {
    encrypted: true,
    cipher: 'sqlcipher',
    detail:
      'SQLCipher v4 format (AES-256-CBC, HMAC-SHA512 per page, 4096-byte pages), raw 256-bit key',
  };
}

/** True when the first 16 bytes of a file are the plaintext SQLite header. Exposed for tests and diagnostics. */
export function hasPlaintextSqliteHeader(path: string): boolean {
  return isPlaintextSqlite(path);
}
