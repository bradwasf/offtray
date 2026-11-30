import { randomBytes } from 'node:crypto';
import { constants as fsc } from 'node:fs';
import { lstat, mkdir, open, readFile, realpath, rename, rm } from 'node:fs/promises';
import { basename, dirname, join, resolve } from 'node:path';
import { SecretKey } from '@shm/contracts';
import { aeadOpen, aeadSeal } from './aead';

/**
 * Where provider credentials live. Never the database. On macOS the server
 * uses a Keychain-backed implementation reached over the desktop IPC pipe;
 * `FileSecretStore` is for headless and development use.
 */
export interface SecretStore {
  get(key: string): Promise<string | null>;
  set(key: string, value: string): Promise<void>;
  delete(key: string): Promise<void>;
}

export class SecretStoreError extends Error {
  constructor(message: string) {
    super(message);
    this.name = 'SecretStoreError';
  }
}

const MAX_VALUE_LENGTH = 65_536;

function checkKey(key: string): void {
  if (!SecretKey.safeParse(key).success) throw new SecretStoreError('invalid secret key name');
}

function checkValue(value: string): void {
  if (typeof value !== 'string' || value.length > MAX_VALUE_LENGTH) {
    throw new SecretStoreError('invalid secret value');
  }
}

/** Run synchronous validation so that failures surface as rejected promises, never sync throws. */
function attempt<T>(fn: () => T | Promise<T>): Promise<T> {
  try {
    return Promise.resolve(fn());
  } catch (e) {
    return Promise.reject(e instanceof Error ? e : new SecretStoreError('secret store failure'));
  }
}

export class MemorySecretStore implements SecretStore {
  readonly #map = new Map<string, string>();

  get(key: string): Promise<string | null> {
    return attempt(() => {
      checkKey(key);
      return this.#map.get(key) ?? null;
    });
  }
  set(key: string, value: string): Promise<void> {
    return attempt(() => {
      checkKey(key);
      checkValue(value);
      this.#map.set(key, value);
    });
  }
  delete(key: string): Promise<void> {
    return attempt(() => {
      checkKey(key);
      this.#map.delete(key);
    });
  }
}

export interface FileSecretStoreOptions {
  /** The sealed store file (created 0600 if missing). */
  path: string;
  /**
   * Owner-supplied file holding the 256-bit wrapping key: exactly 32 raw bytes,
   * or the base64/base64url/hex text encoding of 32 bytes. Must be owned by the
   * current user, mode 0600 or stricter, and must not live in the store's
   * own directory.
   */
  keyFilePath: string;
}

interface StoreFileV1 {
  v: 1;
  /** key name -> base64url AEAD frame. Key names are not secret; values are. */
  entries: Record<string, string>;
}

const AAD_PREFIX = 'shm-secret-store-v1\0';

/**
 * File-backed secret store. Each value is sealed separately with AES-256-GCM
 * (random 96-bit nonce) under the wrapping key, with the key name bound as AAD
 * so values cannot be swapped between names. Writes are atomic: temp file in
 * the same directory (mode 0600, O_EXCL), fsync, rename, fsync directory.
 */
export class FileSecretStore implements SecretStore {
  readonly #path: string;
  readonly #key: Buffer;
  #queue: Promise<unknown> = Promise.resolve();

  private constructor(path: string, key: Buffer) {
    this.#path = path;
    this.#key = key;
  }

  static async open(options: FileSecretStoreOptions): Promise<FileSecretStore> {
    const storePath = resolve(options.path);
    const keyPath = resolve(options.keyFilePath);
    const key = await readWrappingKey(keyPath);
    await mkdir(dirname(storePath), { recursive: true, mode: 0o700 });
    const storeDir = await realpath(dirname(storePath));
    const keyDir = await realpath(dirname(keyPath));
    if (storeDir === keyDir) {
      throw new SecretStoreError('the key file must not be stored beside the secret store');
    }
    const store = new FileSecretStore(storePath, key);
    const existing = await lstat(storePath).catch((e: NodeJS.ErrnoException) => {
      if (e.code === 'ENOENT') return null;
      throw e;
    });
    if (existing) {
      if (!existing.isFile()) throw new SecretStoreError('secret store path is not a regular file');
      if ((existing.mode & 0o077) !== 0) {
        throw new SecretStoreError('secret store file is accessible by group or others');
      }
      // Fail early on a wrong key or a corrupt file.
      const data = await store.#read();
      const first = Object.entries(data.entries)[0];
      if (first) store.#unseal(first[0], first[1]);
    } else {
      await store.#write({ v: 1, entries: {} });
    }
    return store;
  }

  get(key: string): Promise<string | null> {
    return this.#serialize(async () => {
      checkKey(key);
      const data = await this.#read();
      const frame = data.entries[key];
      return frame === undefined ? null : this.#unseal(key, frame);
    });
  }

  set(key: string, value: string): Promise<void> {
    return this.#serialize(async () => {
      checkKey(key);
      checkValue(value);
      const data = await this.#read();
      data.entries[key] = aeadSeal(this.#key, Buffer.from(value, 'utf8'), aad(key)).toString(
        'base64url',
      );
      await this.#write(data);
    });
  }

  delete(key: string): Promise<void> {
    return this.#serialize(async () => {
      checkKey(key);
      const data = await this.#read();
      if (!(key in data.entries)) return;
      delete data.entries[key];
      await this.#write(data);
    });
  }

  #unseal(key: string, frame: string): string {
    try {
      return aeadOpen(this.#key, Buffer.from(frame, 'base64url'), aad(key)).toString('utf8');
    } catch {
      throw new SecretStoreError('secret could not be decrypted (wrong key or tampered file)');
    }
  }

  #serialize<T>(fn: () => Promise<T>): Promise<T> {
    const run = this.#queue.then(fn, fn);
    this.#queue = run.catch(() => undefined);
    return run;
  }

  async #read(): Promise<StoreFileV1> {
    let text: string;
    try {
      text = await readFile(this.#path, 'utf8');
    } catch {
      throw new SecretStoreError('secret store file is unreadable');
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(text);
    } catch {
      throw new SecretStoreError('secret store file is corrupt');
    }
    if (
      typeof parsed !== 'object' ||
      parsed === null ||
      (parsed as { v?: unknown }).v !== 1 ||
      typeof (parsed as { entries?: unknown }).entries !== 'object' ||
      (parsed as { entries?: unknown }).entries === null
    ) {
      throw new SecretStoreError('secret store file has an unknown format');
    }
    const entries: Record<string, string> = Object.create(null) as Record<string, string>;
    for (const [k, v] of Object.entries((parsed as StoreFileV1).entries)) {
      if (typeof v !== 'string' || !SecretKey.safeParse(k).success) {
        throw new SecretStoreError('secret store file is corrupt');
      }
      entries[k] = v;
    }
    return { v: 1, entries };
  }

  async #write(data: StoreFileV1): Promise<void> {
    const dir = dirname(this.#path);
    const tmp = join(dir, `.${basename(this.#path)}.${randomBytes(8).toString('hex')}.tmp`);
    const fh = await open(tmp, fsc.O_WRONLY | fsc.O_CREAT | fsc.O_EXCL, 0o600);
    try {
      await fh.writeFile(JSON.stringify(data), 'utf8');
      await fh.sync();
    } catch (e) {
      await fh.close();
      await rm(tmp, { force: true });
      throw e;
    }
    await fh.close();
    try {
      await rename(tmp, this.#path);
    } catch (e) {
      await rm(tmp, { force: true });
      throw e;
    }
    const dh = await open(dir, fsc.O_RDONLY);
    try {
      await dh.sync();
    } finally {
      await dh.close();
    }
  }
}

function aad(key: string): Buffer {
  return Buffer.from(AAD_PREFIX + key, 'utf8');
}

async function readWrappingKey(keyPath: string): Promise<Buffer> {
  const st = await lstat(keyPath).catch(() => {
    throw new SecretStoreError('key file not found');
  });
  if (!st.isFile()) throw new SecretStoreError('key file is not a regular file');
  if ((st.mode & 0o077) !== 0) {
    throw new SecretStoreError('key file is accessible by group or others (require mode 0600)');
  }
  if (typeof process.getuid === 'function' && st.uid !== process.getuid()) {
    throw new SecretStoreError('key file is not owned by the current user');
  }
  const raw = await readFile(keyPath);
  if (raw.length === 32) return raw;
  const text = raw.toString('utf8').trim();
  let decoded: Buffer | null = null;
  if (/^[0-9a-fA-F]{64}$/.test(text)) decoded = Buffer.from(text, 'hex');
  else if (/^[A-Za-z0-9+/_-]{43}=?$/.test(text)) decoded = Buffer.from(text, 'base64url');
  raw.fill(0);
  if (!decoded || decoded.length !== 32) {
    throw new SecretStoreError('key file must contain exactly 32 bytes (raw, hex or base64)');
  }
  return decoded;
}
