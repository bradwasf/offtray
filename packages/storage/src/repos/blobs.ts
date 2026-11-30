import { createHash, type Hash } from 'node:crypto';
import type { AccountId } from '@shm/contracts';
import type { Ctx } from '../context';
import { BlobIntegrityError, StorageValidationError } from '../errors';
import { type BlobId, newId } from '../util';

/** Chunk size for blob rows. Large blobs are never held in one row. */
export const BLOB_CHUNK_BYTES = 256 * 1024;

export type BlobKind =
  'raw_message' | 'draft_attachment' | 'attachment' | 'outbound_message' | 'other';

export interface BlobInfo {
  id: BlobId;
  accountId: AccountId | null;
  kind: BlobKind;
  sizeBytes: number;
  chunkCount: number;
  sha256: string | null;
  complete: boolean;
  createdAt: number;
}

interface BlobRow {
  id: string;
  account_id: string | null;
  kind: string;
  size_bytes: number;
  chunk_count: number;
  sha256: string | null;
  state: string;
  created_at: number;
}

const toInfo = (r: BlobRow): BlobInfo => ({
  id: r.id as BlobId,
  accountId: r.account_id as AccountId | null,
  kind: r.kind as BlobKind,
  sizeBytes: r.size_bytes,
  chunkCount: r.chunk_count,
  sha256: r.sha256,
  complete: r.state === 'complete',
  createdAt: r.created_at,
});

/** Incremental writer for content that arrives in pieces (uploads, streamed fetches). */
export interface BlobWriter {
  readonly id: BlobId;
  write(data: Uint8Array): void;
  /** Flush the tail, record size and SHA-256, mark complete. */
  finish(): BlobInfo;
  /** Discard everything written so far. */
  abort(): void;
}

/**
 * Encrypted blob store in the attached `blobs` database (same SQLCipher key,
 * page HMAC on). Content is split into 256 KiB chunks and carries a SHA-256
 * that is verified on every full read.
 */
export class BlobsRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  put(data: Uint8Array, options: { accountId?: AccountId | null; kind: BlobKind }): BlobId {
    return this.#ctx.tx(() => {
      const w = this.createWriter(options);
      w.write(data);
      return w.finish().id;
    });
  }

  createWriter(options: { accountId?: AccountId | null; kind: BlobKind }): BlobWriter {
    const ctx = this.#ctx;
    const id = newId<BlobId>();
    ctx.run(
      `INSERT INTO blobs.blobs (id, account_id, kind, state, created_at) VALUES (?, ?, ?, 'writing', ?)`,
      id,
      options.accountId ?? null,
      options.kind,
      ctx.now(),
    );
    let hash: Hash | null = createHash('sha256');
    let pending = Buffer.alloc(0);
    let seq = 0;
    let size = 0;
    const flush = (chunk: Buffer) => {
      ctx.run(
        'INSERT INTO blobs.blob_chunks (blob_id, seq, data) VALUES (?, ?, ?)',
        id,
        seq++,
        chunk,
      );
    };
    return {
      id,
      write(data: Uint8Array) {
        if (!hash) throw new StorageValidationError('blob writer is closed');
        const buf = Buffer.from(data.buffer, data.byteOffset, data.byteLength);
        hash.update(buf);
        size += buf.length;
        pending = pending.length === 0 ? Buffer.from(buf) : Buffer.concat([pending, buf]);
        while (pending.length >= BLOB_CHUNK_BYTES) {
          flush(pending.subarray(0, BLOB_CHUNK_BYTES));
          pending = pending.subarray(BLOB_CHUNK_BYTES);
        }
      },
      finish() {
        if (!hash) throw new StorageValidationError('blob writer is closed');
        if (pending.length > 0) flush(pending);
        const sha = hash.digest('hex');
        hash = null;
        ctx.run(
          `UPDATE blobs.blobs SET size_bytes = ?, chunk_count = ?, sha256 = ?, state = 'complete' WHERE id = ?`,
          size,
          seq,
          sha,
          id,
        );
        return {
          id,
          accountId: options.accountId ?? null,
          kind: options.kind,
          sizeBytes: size,
          chunkCount: seq,
          sha256: sha,
          complete: true,
          createdAt: ctx.now(),
        };
      },
      abort() {
        hash = null;
        ctx.run('DELETE FROM blobs.blob_chunks WHERE blob_id = ?', id);
        ctx.run('DELETE FROM blobs.blobs WHERE id = ?', id);
      },
    };
  }

  stat(id: BlobId): BlobInfo | null {
    const row = this.#ctx.get<BlobRow>('SELECT * FROM blobs.blobs WHERE id = ?', id);
    return row ? toInfo(row) : null;
  }

  /** Whole blob, integrity-checked. Null when missing or incomplete. */
  get(id: BlobId): Buffer | null {
    const info = this.stat(id);
    if (!info?.complete) return null;
    const chunks = this.#ctx
      .all<{ data: Buffer }>(
        'SELECT data FROM blobs.blob_chunks WHERE blob_id = ? ORDER BY seq',
        id,
      )
      .map((r) => r.data);
    const buf = Buffer.concat(chunks);
    if (
      chunks.length !== info.chunkCount ||
      buf.length !== info.sizeBytes ||
      createHash('sha256').update(buf).digest('hex') !== info.sha256
    ) {
      throw new BlobIntegrityError();
    }
    return buf;
  }

  /**
   * Stream a blob chunk by chunk (each chunk is a separate read, so no read
   * transaction is held across awaits). The SHA-256 is checked at the end; on
   * mismatch the iterator throws `BlobIntegrityError` after the last chunk.
   */
  async *stream(id: BlobId): AsyncGenerator<Buffer, void, undefined> {
    const info = this.stat(id);
    if (!info?.complete) throw new StorageValidationError('blob not found');
    const hash = createHash('sha256');
    let size = 0;
    for (let seq = 0; seq < info.chunkCount; seq++) {
      const row = this.#ctx.get<{ data: Buffer }>(
        'SELECT data FROM blobs.blob_chunks WHERE blob_id = ? AND seq = ?',
        id,
        seq,
      );
      if (!row) throw new BlobIntegrityError();
      hash.update(row.data);
      size += row.data.length;
      yield row.data;
      await Promise.resolve();
    }
    if (size !== info.sizeBytes || hash.digest('hex') !== info.sha256)
      throw new BlobIntegrityError();
  }

  delete(id: BlobId): boolean {
    return this.#ctx.tx(() => {
      this.#ctx.run('DELETE FROM blobs.blob_chunks WHERE blob_id = ?', id);
      return this.#ctx.run('DELETE FROM blobs.blobs WHERE id = ?', id).changes > 0;
    });
  }

  deleteMany(ids: readonly (string | null)[]): number {
    let n = 0;
    for (const id of ids) if (id && this.delete(id as BlobId)) n++;
    return n;
  }

  /** Delete every blob of an account (account purge). */
  deleteForAccount(accountId: AccountId): number {
    return this.#ctx.tx(() => {
      this.#ctx.run(
        `DELETE FROM blobs.blob_chunks WHERE blob_id IN (SELECT id FROM blobs.blobs WHERE account_id = ?)`,
        accountId,
      );
      return this.#ctx.run('DELETE FROM blobs.blobs WHERE account_id = ?', accountId).changes;
    });
  }

  /** Size accounting, optionally per account. Only complete blobs count. */
  usage(accountId?: AccountId): { count: number; bytes: number } {
    const row =
      accountId === undefined
        ? this.#ctx.get<{ n: number; b: number | null }>(
            `SELECT count(*) AS n, sum(size_bytes) AS b FROM blobs.blobs WHERE state = 'complete'`,
          )
        : this.#ctx.get<{ n: number; b: number | null }>(
            `SELECT count(*) AS n, sum(size_bytes) AS b FROM blobs.blobs
             WHERE state = 'complete' AND account_id = ?`,
            accountId,
          );
    return { count: row?.n ?? 0, bytes: row?.b ?? 0 };
  }

  /**
   * Remove blobs nobody references (crash between the two database files, an
   * aborted upload) that are older than `olderThanMs`. Returns the number removed.
   */
  sweepOrphans(olderThanMs = 60 * 60_000): number {
    const cutoff = this.#ctx.now() - olderThanMs;
    return this.#ctx.tx(() => {
      const ids = this.#ctx.all<{ id: string }>(
        `SELECT id FROM blobs.blobs b WHERE b.created_at < ? AND (b.state = 'writing' OR NOT (
           EXISTS (SELECT 1 FROM main.messages WHERE raw_blob_id = b.id)
           OR EXISTS (SELECT 1 FROM main.attachments WHERE blob_id = b.id)
           OR EXISTS (SELECT 1 FROM main.draft_attachments WHERE blob_id = b.id)
           OR EXISTS (SELECT 1 FROM main.send_jobs WHERE raw_blob_id = b.id)))`,
        cutoff,
      );
      return this.deleteMany(ids.map((r) => r.id));
    });
  }
}
