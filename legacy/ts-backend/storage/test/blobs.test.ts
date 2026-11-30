import { randomBytes } from 'node:crypto';
import { readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import { BLOB_CHUNK_BYTES, BlobIntegrityError, Store } from '../src';
import { labelsAccount, msg, openRaw, openTestStore } from './helpers';

describe('blob store', () => {
  it('chunks large blobs, reads and streams them back intact', async () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    const data = randomBytes(BLOB_CHUNK_BYTES * 3 + 12_345);
    const id = store.blobs.put(data, { accountId: a, kind: 'raw_message' });
    const info = store.blobs.stat(id);
    expect(info).toMatchObject({
      sizeBytes: data.length,
      chunkCount: 4,
      complete: true,
      accountId: a,
    });
    expect(store.blobs.get(id)?.equals(data)).toBe(true);
    const parts: Buffer[] = [];
    for await (const chunk of store.blobs.stream(id)) parts.push(chunk);
    expect(parts).toHaveLength(4);
    expect(Buffer.concat(parts).equals(data)).toBe(true);
    expect(store.blobs.usage(a)).toEqual({ count: 1, bytes: data.length });
    expect(store.blobs.delete(id)).toBe(true);
    expect(store.blobs.get(id)).toBeNull();
    expect(store.blobs.delete(id)).toBe(false);
  });

  it('writes incrementally and can abort', () => {
    const { store } = openTestStore();
    const w = store.blobs.createWriter({ kind: 'draft_attachment' });
    const pieces = Array.from({ length: 10 }, () => randomBytes(70_000));
    for (const p of pieces) w.write(p);
    const info = w.finish();
    expect(info.sizeBytes).toBe(700_000);
    expect(store.blobs.get(info.id)?.equals(Buffer.concat(pieces))).toBe(true);
    const aborted = store.blobs.createWriter({ kind: 'other' });
    aborted.write(randomBytes(10));
    aborted.abort();
    expect(store.blobs.stat(aborted.id)).toBeNull();
    const empty = store.blobs.put(Buffer.alloc(0), { kind: 'other' });
    expect(store.blobs.get(empty)?.length).toBe(0);
  });

  it('detects modified content through the SHA-256', async () => {
    const { store, dataDir, key } = openTestStore();
    const id = store.blobs.put(randomBytes(BLOB_CHUNK_BYTES + 10), { kind: 'other' });
    const raw = openRaw(dataDir, key);
    raw
      .prepare('UPDATE blobs.blob_chunks SET data = ? WHERE blob_id = ? AND seq = 1')
      .run(randomBytes(10), id);
    raw.close();
    expect(() => store.blobs.get(id)).toThrow(BlobIntegrityError);
    const read = async () => {
      for await (const _ of store.blobs.stream(id)) {
        // drain
      }
    };
    await expect(read()).rejects.toThrow(BlobIntegrityError);
  });

  it('SQLCipher page HMAC is on: a flipped byte in the file is detected', () => {
    const { store, dataDir, key } = openTestStore();
    const id = store.blobs.put(randomBytes(BLOB_CHUNK_BYTES * 2), { kind: 'other' });
    store.close();
    const file = join(dataDir, 'blobs.db');
    const bytes = readFileSync(file);
    expect(statSync(file).size).toBeGreaterThan(8 * 4096);
    // Flip one byte in a page in the middle of the chunk data, leaving page 1 intact.
    const offset = Math.floor(bytes.length / 4096 / 2) * 4096 + 1000;
    bytes[offset] = (bytes[offset] ?? 0) ^ 0xff;
    writeFileSync(file, bytes);
    const again = Store.open({ dataDir, key });
    expect(() => again.blobs.get(id)).toThrow(expect.objectContaining({ code: 'SQLITE_CORRUPT' }));
    again.close();
  });

  it('sweeps unreferenced and incomplete blobs but keeps referenced ones', () => {
    const { store, clock } = openTestStore();
    const a = labelsAccount(store);
    const m = store.messages.upsert(a, msg());
    const referenced = store.blobs.put(Buffer.from('raw'), { accountId: a, kind: 'raw_message' });
    store.messages.setRawBlob(m.messageId, referenced);
    const orphan = store.blobs.put(Buffer.from('orphan'), { accountId: a, kind: 'raw_message' });
    const partial = store.blobs.createWriter({ accountId: a, kind: 'other' });
    partial.write(Buffer.from('half'));
    clock.advance(2 * 3600_000);
    expect(store.blobs.sweepOrphans()).toBe(2);
    expect(store.blobs.stat(referenced)).not.toBeNull();
    expect(store.blobs.stat(orphan)).toBeNull();
    expect(store.blobs.stat(partial.id)).toBeNull();
  });

  it('replacing or removing a message deletes its raw blob', () => {
    const { store } = openTestStore();
    const a = labelsAccount(store);
    const m = store.messages.upsert(a, msg({ key: 'x' }));
    const b1 = store.blobs.put(Buffer.from('one'), { accountId: a, kind: 'raw_message' });
    const b2 = store.blobs.put(Buffer.from('two'), { accountId: a, kind: 'raw_message' });
    store.messages.setRawBlob(m.messageId, b1);
    store.messages.setRawBlob(m.messageId, b2);
    expect(store.blobs.stat(b1)).toBeNull();
    store.messages.remove(a, 'x');
    expect(store.blobs.stat(b2)).toBeNull();
  });
});
