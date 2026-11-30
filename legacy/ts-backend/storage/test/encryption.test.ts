import { readdirSync, readFileSync, statSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import Database from 'better-sqlite3-multiple-ciphers';
import type { IdentityId, OperationId, SessionId } from '@shm/contracts';
import { describe, expect, it } from 'vitest';
import {
  hasPlaintextSqliteHeader,
  PlaintextDatabaseError,
  Store,
  StorageValidationError,
  WrongKeyError,
} from '../src';
import { labelsAccount, msg, newKey, openTestStore, tempDir } from './helpers';

/** Every file under `dir`, recursively. */
function filesIn(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? filesIn(join(dir, e.name)) : [join(dir, e.name)],
  );
}

describe('encryption at rest', () => {
  it('no canary appears in any file of the data directory or the backup snapshot', () => {
    const { store, dataDir, key } = openTestStore();
    const tag = `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`;
    const C = {
      subject: `CANARYSUBJ${tag}`,
      text: `CANARYTEXT${tag}`,
      html: `CANARYHTML${tag}`,
      fts: `CANARYFTSWORD${tag}`,
      blob: `CANARYBLOB${tag}`,
      draft: `CANARYDRAFT${tag}`,
      draftAtt: `CANARYDRAFTATT${tag}`,
      session: `CANARYSESSIONHASH${tag}`,
      prefs: `CANARYTZ${tag}`.slice(0, 60),
      address: `canaryaddr${tag}`,
      mutation: `CANARYMUTATION${tag}`,
      event: `CANARYEVENT${tag}`,
    };
    const acct = labelsAccount(store);
    const identity = store.accounts.setIdentities(acct, [
      {
        key: 'id1',
        name: 'Owner',
        address: 'owner@example.com',
        isDefault: true,
        providerConfirmed: true,
      },
    ])[0];
    // Many messages so the WAL sees real page churn.
    let messageId = null;
    for (let i = 0; i < 300; i++) {
      const r = store.messages.upsert(
        acct,
        msg({
          h: {
            subject: i === 0 ? C.subject : `filler ${i}`,
            from: [{ name: null, address: `${C.address}@example.com` }],
          },
        }),
      );
      if (i === 0) messageId = r.messageId;
    }
    if (!messageId) throw new Error('unreachable');
    store.messages.putBody(messageId, {
      text: `hello ${C.text} ${C.fts}`,
      html: `<p>${C.html}</p>`,
      rawHeaders: `Subject: ${C.subject}`,
    });
    const blobId = store.blobs.put(Buffer.from(`raw message ${C.blob} `.repeat(50_000)), {
      accountId: acct,
      kind: 'raw_message',
    });
    store.messages.setRawBlob(messageId, blobId);
    const draft = store.drafts.create({
      accountId: acct,
      kind: 'new',
      identityId: identity?.id as IdentityId,
      content: { subject: C.draft, bodyText: C.draft },
    });
    store.drafts.addAttachment(draft.id, {
      filename: 'note.txt',
      mimeType: 'text/plain',
      data: Buffer.from(C.draftAtt),
    });
    store.sessions.insert({
      id: 'sess1' as SessionId,
      tokenHash: `${C.session}${'x'.repeat(40)}`,
      kind: 'desktop',
      deviceName: 'Test',
      createdAt: 1,
      lastSeenAt: 1,
      expiresAt: Date.now() + 1e9,
    });
    store.preferences.patch({ timezone: C.prefs });
    store.mutations.enqueue({
      operationId: 'op1' as OperationId,
      accountId: acct,
      type: 'archive',
      payload: { note: C.mutation },
    });
    store.securityEvents.append('session_created', { detail: { note: C.event } });

    // Search for the canary works (the index really contains it).
    const found = store.search.search(
      {
        text: [C.fts],
        from: [],
        to: [],
        subject: [],
        hasAttachment: null,
        unread: null,
        starred: null,
        placement: null,
        after: null,
        before: null,
      },
      { limit: 10 },
    );
    expect(found.items).toHaveLength(1);

    // Scan with the WAL populated (before checkpoint), then after a checkpoint, then the backup.
    const scan = (dir: string) => {
      const files = filesIn(dir);
      expect(files.length).toBeGreaterThan(0);
      for (const f of files) {
        const bytes = readFileSync(f);
        for (const [name, canary] of Object.entries(C)) {
          expect(bytes.includes(Buffer.from(canary)), `${name} in ${f}`).toBe(false);
          expect(bytes.includes(Buffer.from(canary, 'utf16le')), `${name} (utf16) in ${f}`).toBe(
            false,
          );
        }
      }
      return files;
    };
    const walFiles = scan(dataDir);
    expect(walFiles.some((f) => f.endsWith('-wal'))).toBe(true);
    store.checkpoint('PASSIVE');
    scan(dataDir);
    const backupDir = join(tempDir(), 'snapshot');
    const backup = store.backup(backupDir);
    expect(backup.files).toHaveLength(2);
    scan(backupDir);
    store.checkpoint('TRUNCATE');
    scan(dataDir);
    for (const f of [...filesIn(dataDir), ...backup.files]) {
      if (f.endsWith('.db')) expect(hasPlaintextSqliteHeader(f)).toBe(false);
    }
    // The snapshot opens with the same key and holds the data.
    const snap = Store.open({ dataDir: backupDir, key });
    expect(snap.messages.getBody(messageId)?.text).toContain(C.text);
    expect(snap.blobs.get(blobId)?.length).toBe(
      Buffer.from(`raw message ${C.blob} `.repeat(50_000)).length,
    );
    snap.close();
  });

  it('reports the verified encryption state', () => {
    const { store } = openTestStore();
    const info = store.info();
    expect(info).toMatchObject({ encrypted: true, cipher: 'sqlcipher', schemaVersion: 1 });
    expect(info.detail).toContain('HMAC-SHA512');
  });

  it('creates the data directory 0700 and files 0600', () => {
    const { store, dataDir } = openTestStore();
    labelsAccount(store);
    expect(statSync(dataDir).mode & 0o777).toBe(0o700);
    for (const f of filesIn(dataDir)) expect(statSync(f).mode & 0o777, f).toBe(0o600);
  });

  it('fails cleanly with a typed error on a wrong key and leaves the file intact', () => {
    const { store, dataDir, key } = openTestStore();
    labelsAccount(store);
    store.close();
    expect(() => Store.open({ dataDir, key: newKey() })).toThrow(WrongKeyError);
    const again = Store.open({ dataDir, key });
    expect(again.accounts.list()).toHaveLength(1);
    again.close();
  });

  it('refuses malformed keys', () => {
    const dataDir = join(tempDir(), 'd');
    expect(() => Store.open({ dataDir, key: Buffer.alloc(16, 1) })).toThrow(StorageValidationError);
    expect(() => Store.open({ dataDir, key: Buffer.alloc(32) })).toThrow(StorageValidationError);
  });

  it('refuses to open a plaintext database', () => {
    const dataDir = join(tempDir(), 'plain');
    const { store } = openTestStore({ dataDir });
    store.close();
    // Replace the main file with a plaintext SQLite database.
    const plain = join(tempDir(), 'p.db');
    const db = new Database(plain);
    db.exec('CREATE TABLE t (x); INSERT INTO t VALUES (1)');
    db.close();
    writeFileSync(join(dataDir, 'mail.db'), readFileSync(plain));
    expect(() => Store.open({ dataDir, key: newKey() })).toThrow(PlaintextDatabaseError);
  });

  it('a fresh file never starts with the SQLite magic and is unreadable without the key', () => {
    const { store, dataDir } = openTestStore();
    store.close();
    for (const f of ['mail.db', 'blobs.db']) {
      const p = join(dataDir, f);
      expect(readFileSync(p).subarray(0, 16).toString('latin1')).not.toBe('SQLite format 3\0');
      const raw = new Database(p, { readonly: true });
      expect(() => raw.prepare('SELECT count(*) FROM sqlite_master').get()).toThrow();
      raw.close();
    }
  });
});
