import { randomBytes } from 'node:crypto';
import { chmod, mkdtemp, readdir, readFile, rm, stat, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { FileSecretStore, MemorySecretStore, SecretStoreError } from '../src';

let root: string;
let keyDir: string;
let storeDir: string;
let keyFile: string;
let storeFile: string;

beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), 'shm-secret-'));
  keyDir = join(root, 'keys');
  storeDir = join(root, 'data');
  keyFile = join(keyDir, 'wrap.key');
  storeFile = join(storeDir, 'secrets.json');
  await import('node:fs/promises').then((fs) => fs.mkdir(keyDir, { mode: 0o700 }));
  await writeFile(keyFile, randomBytes(32), { mode: 0o600 });
});

afterEach(async () => {
  await rm(root, { recursive: true, force: true });
});

const CANARY = 'CANARY-secret-7f3a9c1e-synthetic-app-password';

describe('MemorySecretStore', () => {
  it('get/set/delete and validates key names', async () => {
    const s = new MemorySecretStore();
    await s.set('account/a1/imap', 'v');
    expect(await s.get('account/a1/imap')).toBe('v');
    await s.delete('account/a1/imap');
    expect(await s.get('account/a1/imap')).toBeNull();
    await expect(s.set('../escape', 'v')).rejects.toThrow(SecretStoreError);
    await expect(s.get('UPPER')).rejects.toThrow(SecretStoreError);
  });
});

describe('FileSecretStore', () => {
  it('stores sealed values, never the plaintext, with mode 0600', async () => {
    const s = await FileSecretStore.open({ path: storeFile, keyFilePath: keyFile });
    await s.set('account/a1/password', CANARY);
    expect(await s.get('account/a1/password')).toBe(CANARY);
    const bytes = await readFile(storeFile);
    expect(bytes.includes(Buffer.from(CANARY))).toBe(false);
    expect(bytes.includes(Buffer.from(CANARY).toString('base64'))).toBe(false);
    expect((await stat(storeFile)).mode & 0o777).toBe(0o600);
    // Reopen with the same key.
    const again = await FileSecretStore.open({ path: storeFile, keyFilePath: keyFile });
    expect(await again.get('account/a1/password')).toBe(CANARY);
    await again.delete('account/a1/password');
    expect(await again.get('account/a1/password')).toBeNull();
  });

  it('refuses a group- or world-readable key file', async () => {
    for (const mode of [0o640, 0o644, 0o604, 0o660]) {
      await chmod(keyFile, mode);
      await expect(FileSecretStore.open({ path: storeFile, keyFilePath: keyFile })).rejects.toThrow(
        /group or others/,
      );
    }
  });

  it('refuses a missing, short, or co-located key file', async () => {
    await expect(
      FileSecretStore.open({ path: storeFile, keyFilePath: join(keyDir, 'missing') }),
    ).rejects.toThrow(SecretStoreError);
    const short = join(keyDir, 'short.key');
    await writeFile(short, randomBytes(16), { mode: 0o600 });
    await expect(FileSecretStore.open({ path: storeFile, keyFilePath: short })).rejects.toThrow(
      /32 bytes/,
    );
    await expect(
      FileSecretStore.open({ path: join(keyDir, 'secrets.json'), keyFilePath: keyFile }),
    ).rejects.toThrow(/beside/);
  });

  it('accepts a hex-encoded key file', async () => {
    const hexKey = join(keyDir, 'hex.key');
    await writeFile(hexKey, randomBytes(32).toString('hex') + '\n', { mode: 0o600 });
    const s = await FileSecretStore.open({ path: storeFile, keyFilePath: hexKey });
    await s.set('k', 'v');
    expect(await s.get('k')).toBe('v');
  });

  it('refuses a wrong wrapping key and a world-readable store file', async () => {
    const s = await FileSecretStore.open({ path: storeFile, keyFilePath: keyFile });
    await s.set('k', 'v');
    const otherKey = join(keyDir, 'other.key');
    await writeFile(otherKey, randomBytes(32), { mode: 0o600 });
    await expect(FileSecretStore.open({ path: storeFile, keyFilePath: otherKey })).rejects.toThrow(
      /decrypted/,
    );
    await chmod(storeFile, 0o644);
    await expect(FileSecretStore.open({ path: storeFile, keyFilePath: keyFile })).rejects.toThrow(
      /group or others/,
    );
  });

  it('binds the key name: swapping sealed values between names fails', async () => {
    const s = await FileSecretStore.open({ path: storeFile, keyFilePath: keyFile });
    await s.set('a', 'value-a');
    await s.set('b', 'value-b');
    const data = JSON.parse(await readFile(storeFile, 'utf8')) as {
      v: 1;
      entries: Record<string, string>;
    };
    [data.entries.a, data.entries.b] = [data.entries.b ?? '', data.entries.a ?? ''];
    await writeFile(storeFile, JSON.stringify(data), { mode: 0o600 });
    await expect(s.get('a')).rejects.toThrow(SecretStoreError);
  });

  it('writes atomically: concurrent writers never corrupt the file or leave temp files', async () => {
    const s = await FileSecretStore.open({ path: storeFile, keyFilePath: keyFile });
    await Promise.all(Array.from({ length: 40 }, (_, i) => s.set(`k${i}`, `value-${i}`)));
    for (let i = 0; i < 40; i++) expect(await s.get(`k${i}`)).toBe(`value-${i}`);
    expect((await readdir(storeDir)).filter((f) => f.endsWith('.tmp'))).toEqual([]);
    JSON.parse(await readFile(storeFile, 'utf8'));
  });

  it('a failed write leaves the previous file intact', async () => {
    const s = await FileSecretStore.open({ path: storeFile, keyFilePath: keyFile });
    await s.set('k', 'v1');
    const before = await readFile(storeFile);
    await chmod(storeDir, 0o500); // directory not writable: temp file cannot be created
    await expect(s.set('k', 'v2')).rejects.toThrow();
    await chmod(storeDir, 0o700);
    expect((await readFile(storeFile)).equals(before)).toBe(true);
    expect(await s.get('k')).toBe('v1');
  });
});
