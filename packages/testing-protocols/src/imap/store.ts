/**
 * In-memory mail store behind the fake IMAP server. One store is one account.
 * Every change emits an event so selected sessions can report EXISTS,
 * EXPUNGE and FETCH updates, as a real server would to concurrent clients.
 */
import { parseMime, type MimePart } from './mime';

export type SpecialUse =
  '\\All' | '\\Archive' | '\\Drafts' | '\\Flagged' | '\\Junk' | '\\Sent' | '\\Trash';

export interface FakeMessage {
  uid: number;
  flags: Set<string>;
  internalDate: Date;
  raw: Buffer;
  modseq: number;
  /** Lazily parsed structure. */
  parsed: MimePart | null;
}

export interface FakeFolder {
  path: string;
  specialUse: SpecialUse | null;
  selectable: boolean;
  subscribed: boolean;
  uidValidity: number;
  uidNext: number;
  highestModseq: number;
  messages: FakeMessage[];
}

export type StoreEvent =
  | { type: 'exists'; folder: FakeFolder; uid: number; origin: number | null }
  | { type: 'expunge'; folder: FakeFolder; uid: number; origin: number | null }
  | { type: 'flags'; folder: FakeFolder; uid: number; origin: number | null }
  /** Folder identity changed (deleted, renamed or UIDVALIDITY bumped). */
  | { type: 'reset'; folder: FakeFolder; origin: number | null };

export interface AddMessageOptions {
  flags?: string[];
  internalDate?: Date;
}

export class FakeMailStore {
  readonly delimiter: string;
  private readonly folders = new Map<string, FakeFolder>();
  private readonly listeners = new Set<(event: StoreEvent) => void>();
  private modseqCounter = 1;
  private uidValidityCounter: number;

  constructor(options: { delimiter?: string; uidValidityStart?: number } = {}) {
    this.delimiter = options.delimiter ?? '/';
    this.uidValidityCounter = options.uidValidityStart ?? 1000;
    this.createFolder('INBOX');
  }

  onEvent(listener: (event: StoreEvent) => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  private emit(event: StoreEvent): void {
    for (const listener of [...this.listeners]) {
      listener(event);
    }
  }

  private nextModseq(): number {
    this.modseqCounter += 1;
    return this.modseqCounter;
  }

  /* ------------------------------------------------------------- folders */

  static normalize(path: string): string {
    return path.toUpperCase() === 'INBOX' ? 'INBOX' : path;
  }

  listFolders(): FakeFolder[] {
    return [...this.folders.values()];
  }

  getFolder(path: string): FakeFolder | undefined {
    return this.folders.get(FakeMailStore.normalize(path));
  }

  requireFolder(path: string): FakeFolder {
    const folder = this.getFolder(path);
    if (!folder) {
      throw new Error(`fake store: no folder ${JSON.stringify(path)}`);
    }
    return folder;
  }

  createFolder(
    path: string,
    options: { specialUse?: SpecialUse | null; selectable?: boolean; subscribed?: boolean } = {},
  ): FakeFolder {
    const normalized = FakeMailStore.normalize(path);
    const existing = this.folders.get(normalized);
    if (existing) {
      return existing;
    }
    this.uidValidityCounter += 1;
    const folder: FakeFolder = {
      path: normalized,
      specialUse: options.specialUse ?? null,
      selectable: options.selectable ?? true,
      subscribed: options.subscribed ?? true,
      uidValidity: this.uidValidityCounter,
      uidNext: 1,
      highestModseq: this.modseqCounter,
      messages: [],
    };
    this.folders.set(normalized, folder);
    return folder;
  }

  deleteFolder(path: string, origin: number | null = null): void {
    const folder = this.requireFolder(path);
    if (folder.path === 'INBOX') {
      throw new Error('fake store: INBOX cannot be deleted');
    }
    this.folders.delete(folder.path);
    this.emit({ type: 'reset', folder, origin });
  }

  /** Renames a folder and its children. UIDVALIDITY is kept, as RFC 3501 servers usually do. */
  renameFolder(from: string, to: string, origin: number | null = null): void {
    const folder = this.requireFolder(from);
    if (this.getFolder(to)) {
      throw new Error('fake store: target exists');
    }
    const prefix = folder.path + this.delimiter;
    const moved = [folder, ...this.listFolders().filter((f) => f.path.startsWith(prefix))];
    for (const f of moved) {
      this.folders.delete(f.path);
    }
    for (const f of moved) {
      const oldPath = f.path;
      f.path = f === folder ? to : to + oldPath.slice(folder.path.length);
      this.folders.set(f.path, f);
      this.emit({ type: 'reset', folder: f, origin });
    }
  }

  /** Assigns a new UIDVALIDITY and renumbers every message from 1. */
  bumpUidValidity(path: string): number {
    const folder = this.requireFolder(path);
    this.uidValidityCounter += 1;
    folder.uidValidity = this.uidValidityCounter;
    let uid = 0;
    for (const message of folder.messages) {
      uid += 1;
      message.uid = uid;
    }
    folder.uidNext = uid + 1;
    this.emit({ type: 'reset', folder, origin: null });
    return folder.uidValidity;
  }

  setSpecialUse(path: string, specialUse: SpecialUse | null): void {
    this.requireFolder(path).specialUse = specialUse;
  }

  /* ------------------------------------------------------------ messages */

  addMessage(
    path: string,
    raw: Buffer | string,
    options: AddMessageOptions = {},
    origin: number | null = null,
  ): FakeMessage {
    const folder = this.requireFolder(path);
    const modseq = this.nextModseq();
    const message: FakeMessage = {
      uid: folder.uidNext,
      flags: new Set(options.flags ?? []),
      internalDate: options.internalDate ?? new Date(),
      raw: typeof raw === 'string' ? Buffer.from(raw.replace(/\r?\n/g, '\r\n'), 'utf8') : raw,
      modseq,
      parsed: null,
    };
    folder.uidNext += 1;
    folder.highestModseq = modseq;
    folder.messages.push(message);
    this.emit({ type: 'exists', folder, uid: message.uid, origin });
    return message;
  }

  getMessage(path: string, uid: number): FakeMessage | undefined {
    return this.getFolder(path)?.messages.find((m) => m.uid === uid);
  }

  /** Removes messages permanently (an expunge by any client). */
  expunge(path: string, uids: number[], origin: number | null = null): number[] {
    const folder = this.requireFolder(path);
    const removed: number[] = [];
    for (const uid of uids) {
      const index = folder.messages.findIndex((m) => m.uid === uid);
      if (index < 0) {
        continue;
      }
      folder.messages.splice(index, 1);
      removed.push(uid);
    }
    if (removed.length > 0) {
      folder.highestModseq = this.nextModseq();
      for (const uid of removed) {
        this.emit({ type: 'expunge', folder, uid, origin });
      }
    }
    return removed;
  }

  /** Replaces or edits the flags of one message. Returns true when they changed. */
  updateFlags(
    path: string,
    uid: number,
    mode: 'set' | 'add' | 'remove',
    flags: string[],
    origin: number | null = null,
  ): boolean {
    const folder = this.requireFolder(path);
    const message = folder.messages.find((m) => m.uid === uid);
    if (!message) {
      return false;
    }
    const before = [...message.flags].sort().join(' ');
    if (mode === 'set') {
      message.flags = new Set(flags);
    } else if (mode === 'add') {
      for (const f of flags) {
        message.flags.add(f);
      }
    } else {
      for (const f of flags) {
        message.flags.delete(f);
        // flag names are case-insensitive
        for (const existing of [...message.flags]) {
          if (existing.toLowerCase() === f.toLowerCase()) {
            message.flags.delete(existing);
          }
        }
      }
    }
    const after = [...message.flags].sort().join(' ');
    if (before === after) {
      return false;
    }
    message.modseq = this.nextModseq();
    folder.highestModseq = message.modseq;
    this.emit({ type: 'flags', folder, uid, origin });
    return true;
  }

  /** Copies messages; returns [sourceUid, destinationUid] pairs. */
  copy(
    fromPath: string,
    uids: number[],
    toPath: string,
    origin: number | null = null,
  ): Array<[number, number]> {
    const source = this.requireFolder(fromPath);
    const pairs: Array<[number, number]> = [];
    for (const uid of uids) {
      const message = source.messages.find((m) => m.uid === uid);
      if (!message) {
        continue;
      }
      const copy = this.addMessage(
        toPath,
        message.raw,
        {
          flags: [...message.flags].filter((f) => f !== '\\Recent'),
          internalDate: message.internalDate,
        },
        origin,
      );
      pairs.push([uid, copy.uid]);
    }
    return pairs;
  }

  parsed(message: FakeMessage): MimePart {
    if (!message.parsed) {
      message.parsed = parseMime(message.raw);
    }
    return message.parsed;
  }
}
