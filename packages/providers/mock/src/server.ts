/**
 * MockMailServer: provider-side state for one synthetic account.
 *
 * It models either a Gmail-like `labels` provider (many-to-many labels,
 * native threads, archive = remove the inbox label, automatic Sent copies,
 * history-style change log) or an IMAP-like `folders` provider (one folder per
 * message copy, a move re-keys the message, UIDVALIDITY resets, no native
 * threads, the client appends Sent copies).
 *
 * Seeded messages are derived from the dataset on demand; only rows that were
 * touched or added are held in memory, so a 100 000-message dataset stays
 * cheap. Everything that is not re-derivable from the seed can be exported
 * with `snapshot()` and brought back with `restore()`.
 *
 * Besides the provider-facing operations used by `MockProvider`, the class
 * exposes a control API for tests and demos: deliver mail, act as another
 * client, rename/delete/reset mailboxes, expire cursors, revoke credentials,
 * inject failures, reorder/duplicate change delivery and run a live demo.
 */
import {
  type MailboxRole,
  type MutationItemOutcome,
  type MutationOutcome,
  type ProviderIdentity,
  type ProviderMailbox,
  type ProviderMessage,
  type ProviderMessageFlags,
  ProviderError,
  type ProviderMutation,
} from '@shm/contracts';
import {
  composeMessage,
  type HeaderMetadata,
  liveDemoMessage,
  parseMetadata,
  type Persona,
  placementToFolder,
  placementToLabels,
  stableHash,
  type SyntheticDataset,
  type SyntheticIdentity,
  type SyntheticMessage,
} from '@shm/testing';
import { type Clock, type TimerHandle, VirtualClock } from './clock';
import { FailureInjector } from './failures';
import { ServerSnapshot } from './snapshot';
import type {
  ExtraMeta,
  LogEntry,
  MailboxModel,
  MailboxState,
  RowState,
  SentRecord,
} from './types';

export interface MockServerOptions {
  dataset: SyntheticDataset;
  model: MailboxModel;
  /** Defaults to a VirtualClock starting at `dataset.now`. */
  clock?: Clock;
  /** Folders model: system folders this server does not have (their capability is then reported as missing). */
  omitMailboxes?: Array<'archive' | 'junk' | 'trash'>;
  /** Change-log entries kept; cursors older than the retained window become invalid. Default 50 000. */
  maxLogEntries?: number;
  /** Called after every state change, e.g. to persist `snapshot()`. */
  onChange?: () => void;
}

export interface DeliverOptions {
  /** Target mailbox key; defaults to the inbox. */
  mailboxKey?: string;
  flags?: Partial<ProviderMessageFlags>;
  receivedAt?: number;
}

export type DeliverInput =
  | Uint8Array
  | SyntheticMessage
  | {
      from: { name: string | null; address: string };
      subject: string;
      text: string;
      messageId?: string;
    };

const LABEL_SYSTEM: Partial<Record<string, { key: string; name: string }>> = {
  inbox: { key: 'INBOX', name: 'Inbox' },
  sent: { key: 'SENT', name: 'Sent' },
  drafts: { key: 'DRAFT', name: 'Drafts' },
  junk: { key: 'SPAM', name: 'Spam' },
  trash: { key: 'TRASH', name: 'Trash' },
};

const NO_FLAGS: ProviderMessageFlags = {
  seen: false,
  flagged: false,
  answered: false,
  draft: false,
};

const packFlags = (f: ProviderMessageFlags) => `${+f.seen}${+f.flagged}${+f.answered}${+f.draft}`;
const unpackFlags = (s: string): ProviderMessageFlags => ({
  seen: s[0] === '1',
  flagged: s[1] === '1',
  answered: s[2] === '1',
  draft: s[3] === '1',
});

const toB64 = (b: Uint8Array) =>
  Buffer.from(b.buffer, b.byteOffset, b.byteLength).toString('base64');
const fromB64 = (s: string) => new Uint8Array(Buffer.from(s, 'base64'));

export class MockMailServer {
  readonly model: MailboxModel;
  readonly dataset: SyntheticDataset;
  readonly clock: Clock;
  readonly failures = new FailureInjector();
  /** Duplicate and/or reorder changes within incremental batches (deterministically). */
  readonly chaos = { duplicate: false, reorder: false };

  private readonly baseCount: number;
  private readonly maxLogEntries: number;
  private readonly omit: ReadonlySet<string>;
  private mailboxes = new Map<string, MailboxState>();
  private touched = new Map<number, RowState>();
  private keyIndex = new Map<string, number>();
  private threadIndex: Map<string, string> | null = null;
  private log: LogEntry[] = [];
  private seq = 0;
  private logStart = 0;
  private epoch = 1;
  private nextRow: number;
  private nextMailboxOrd = 1;
  private nextSentId = 1;
  private sent: SentRecord[] = [];
  private revoked = false;
  private listeners = new Set<() => void>();
  private liveCounter = 0;
  private liveTimer: TimerHandle | null = null;
  private liveRunning = false;
  private liveChain: Promise<void> = Promise.resolve();

  constructor(options: MockServerOptions) {
    this.model = options.model;
    this.dataset = options.dataset;
    this.clock = options.clock ?? new VirtualClock(options.dataset.now);
    this.baseCount = options.dataset.size;
    this.nextRow = this.baseCount;
    this.maxLogEntries = options.maxLogEntries ?? 50_000;
    this.omit = new Set(this.model === 'folders' ? (options.omitMailboxes ?? []) : []);
    if (options.onChange) this.listeners.add(options.onChange);
    this.seedMailboxes();
  }

  /* ------------------------------------------------------------ seeding */

  private seedMailboxes(): void {
    for (const mb of this.dataset.mailboxes) {
      if (this.model === 'labels') {
        if (mb.id === 'archive') continue;
        const sys = LABEL_SYSTEM[mb.id];
        const key = sys?.key ?? `Label_${this.nextMailboxOrd}`;
        this.addMailboxState({
          key,
          kind: 'label',
          role: mb.role,
          name: sys?.name ?? mb.name,
          path: sys ? [sys.name] : mb.path,
          parentKey: this.parentKeyFor(mb.path),
          logicalId: mb.id,
          createdSeq: 0,
        });
      } else {
        if (this.omit.has(mb.id)) continue;
        this.addMailboxState({
          key: `F${this.nextMailboxOrd}`,
          kind: 'folder',
          role: mb.role,
          name: mb.name,
          path: mb.path,
          parentKey: this.parentKeyFor(mb.path),
          logicalId: mb.id,
          createdSeq: 0,
        });
      }
    }
  }

  private parentKeyFor(path: string[]): string | null {
    if (path.length < 2) return null;
    const parentPath = path.slice(0, -1).join('/');
    for (const m of this.mailboxes.values()) if (m.path.join('/') === parentPath) return m.key;
    return null;
  }

  private addMailboxState(
    m: Omit<MailboxState, 'ord' | 'selectable' | 'uidValidity' | 'initialUidValidity' | 'uidNext'>,
  ): MailboxState {
    const ord = this.nextMailboxOrd++;
    const state: MailboxState = {
      ...m,
      ord,
      selectable: true,
      uidValidity: 1000 + ord,
      initialUidValidity: 1000 + ord,
      uidNext: this.baseCount + 1,
    };
    this.mailboxes.set(state.key, state);
    return state;
  }

  private logicalKey(id: string): string | undefined {
    for (const m of this.mailboxes.values()) if (m.logicalId === id) return m.key;
    return undefined;
  }

  private labelKeyFor(row: number): string {
    return `m${row.toString(16).padStart(8, '0')}`;
  }

  private folderKeyFor(mailboxKey: string, uidValidity: number, uid: number): string {
    return `${mailboxKey}/${uidValidity}/${uid}`;
  }

  private threadKeyFor(threadId: string): string {
    return `t${stableHash(`${this.dataset.seed}:${threadId}`, 16)}`;
  }

  /** Derives an untouched seeded row from the dataset. */
  private baseRow(i: number): RowState {
    const m = this.dataset.message(i);
    let mailboxKeys: string[];
    let key: string;
    let uid: number | null = null;
    if (this.model === 'labels') {
      mailboxKeys = placementToLabels(m.placement)
        .map((id) => this.logicalKey(id))
        .filter((k): k is string => k !== undefined);
      key = this.labelKeyFor(i);
    } else {
      const folderKey =
        this.logicalKey(placementToFolder(m.placement)) ??
        this.logicalKey(m.placement.location) ??
        this.roleKey('inbox');
      const folder = this.mailboxes.get(folderKey ?? '');
      if (!folder) throw new Error('mock server has no inbox');
      mailboxKeys = [folder.key];
      uid = i + 1;
      key = this.folderKeyFor(folder.key, folder.initialUidValidity, uid);
    }
    return {
      row: i,
      key,
      base: i,
      extra: null,
      mailboxKeys,
      flags: { ...m.flags },
      receivedAt: m.receivedAt,
      createdSeq: 0,
      removed: false,
      threadKey: this.threadKeyFor(m.threadId),
      uid,
    };
  }

  /* ---------------------------------------------------------- row access */

  /** Current state of a row, or null when it does not exist (any more). */
  rowAt(row: number): RowState | null {
    const t = this.touched.get(row);
    if (t) return t.removed ? null : t;
    if (row >= 0 && row < this.baseCount) return this.baseRow(row);
    return null;
  }

  /** Mutable, stored state of a row (materialises seeded rows). */
  private touch(row: number): RowState | null {
    const existing = this.touched.get(row);
    if (existing) return existing.removed ? null : existing;
    if (row < 0 || row >= this.baseCount) return null;
    const derived = this.baseRow(row);
    this.touched.set(row, derived);
    this.keyIndex.set(derived.key, row);
    return derived;
  }

  rowByKey(key: string): RowState | null {
    const indexed = this.keyIndex.get(key);
    if (indexed !== undefined) {
      const r = this.rowAt(indexed);
      return r && r.key === key ? r : null;
    }
    let row: number | null = null;
    if (this.model === 'labels') {
      const m = /^m([0-9a-f]{8,})$/.exec(key);
      if (m) row = parseInt(m[1] as string, 16);
    } else {
      const m = /^[^/]+\/\d+\/(\d+)$/.exec(key);
      if (m) row = Number(m[1]) - 1;
    }
    if (row === null || row >= this.baseCount || this.touched.has(row)) return null;
    const derived = this.rowAt(row);
    return derived && derived.key === key ? derived : null;
  }

  /** Every live row in row order. */
  *rows(): Generator<RowState> {
    for (let i = 0; i < this.baseCount; i++) {
      const r = this.rowAt(i);
      if (r) yield r;
    }
    for (const r of this.touched.values()) if (r.row >= this.baseCount && !r.removed) yield r;
  }

  /** Live rows after `afterRow` that existed at `baselineSeq`, in row order. */
  *rowsAfter(afterRow: number, baselineSeq: number): Generator<RowState> {
    for (let i = Math.max(0, afterRow + 1); i < this.baseCount; i++) {
      const r = this.rowAt(i);
      if (r && r.createdSeq <= baselineSeq) yield r;
    }
    for (const r of this.touched.values()) {
      if (r.row >= this.baseCount && r.row > afterRow && !r.removed && r.createdSeq <= baselineSeq)
        yield r;
    }
  }

  metaOf(r: RowState): {
    headers: HeaderMetadata;
    snippet: string | null;
    hasAttachments: boolean;
    sizeBytes: number;
  } {
    if (r.extra) {
      return {
        headers: r.extra.headers,
        snippet: r.extra.snippet,
        hasAttachments: r.extra.hasAttachments,
        sizeBytes: r.extra.raw.length,
      };
    }
    const m = this.dataset.message(r.base as number);
    return {
      headers: m.headers,
      snippet: m.snippet,
      hasAttachments: m.hasAttachments,
      sizeBytes: m.sizeBytes,
    };
  }

  rawOf(r: RowState): Uint8Array {
    return r.extra ? r.extra.raw.slice() : this.dataset.message(r.base as number).raw();
  }

  toProviderMessage(r: RowState): ProviderMessage {
    const meta = this.metaOf(r);
    const h = meta.headers;
    return {
      key: r.key,
      threadKey: this.model === 'labels' ? r.threadKey : null,
      mailboxKeys: [...r.mailboxKeys],
      flags: { ...r.flags },
      receivedAt: r.receivedAt,
      sizeBytes: meta.sizeBytes,
      headers: {
        messageId: h.messageId,
        inReplyTo: h.inReplyTo,
        references: [...h.references],
        subject: h.subject,
        date: h.date,
        from: h.from.map((a) => ({ ...a })),
        to: h.to.map((a) => ({ ...a })),
        cc: h.cc.map((a) => ({ ...a })),
        bcc: h.bcc.map((a) => ({ ...a })),
        replyTo: h.replyTo.map((a) => ({ ...a })),
      },
      // Gmail-like providers supply a snippet; IMAP does not.
      snippet: this.model === 'labels' ? meta.snippet : null,
      hasAttachments: meta.hasAttachments,
    };
  }

  /* ---------------------------------------------------------- mailboxes */

  mailboxStates(): MailboxState[] {
    return [...this.mailboxes.values()].sort((a, b) => a.ord - b.ord);
  }

  mailbox(key: string): MailboxState | undefined {
    return this.mailboxes.get(key);
  }

  roleKey(role: MailboxRole): string | undefined {
    for (const m of this.mailboxes.values()) if (m.role === role) return m.key;
    return undefined;
  }

  toProviderMailbox(m: MailboxState): ProviderMailbox {
    return {
      key: m.key,
      kind: m.kind,
      role: m.role,
      name: m.name,
      path: [...m.path],
      parentKey: m.parentKey,
      selectable: m.selectable,
    };
  }

  listMailboxes(): ProviderMailbox[] {
    return this.mailboxStates().map((m) => this.toProviderMailbox(m));
  }

  listIdentities(): ProviderIdentity[] {
    return this.dataset.identities.map((i: SyntheticIdentity) => ({ ...i }));
  }

  identity(key: string): ProviderIdentity | undefined {
    return this.listIdentities().find((i) => i.key === key);
  }

  /* ----------------------------------------------------- change log/state */

  get headSeq(): number {
    return this.seq;
  }

  get cursorEpoch(): number {
    return this.epoch;
  }

  /** Lowest sequence a cursor may resume from. */
  get logFloor(): number {
    return this.logStart;
  }

  get credentialsRevoked(): boolean {
    return this.revoked;
  }

  /** Log entries with sequence greater than `seq`, oldest first. */
  logAfter(seq: number): LogEntry[] {
    let lo = 0;
    let hi = this.log.length;
    while (lo < hi) {
      const mid = (lo + hi) >>> 1;
      if ((this.log[mid] as LogEntry).s <= seq) lo = mid + 1;
      else hi = mid;
    }
    return this.log.slice(lo);
  }

  private append(entry: { t: LogEntry['t'] } & Record<string, unknown>): number {
    this.seq++;
    this.log.push({ ...entry, s: this.seq } as LogEntry);
    if (this.log.length > this.maxLogEntries) {
      const drop = this.log.length - this.maxLogEntries;
      this.logStart = (this.log[drop - 1] as LogEntry).s;
      this.log.splice(0, drop);
    }
    return this.seq;
  }

  private changed(): void {
    for (const l of [...this.listeners]) {
      try {
        l();
      } catch {
        // A failing listener must not break the provider.
      }
    }
  }

  /** Subscribe to state changes (persistence, waitForChanges). Returns an unsubscribe function. */
  subscribe(listener: () => void): () => void {
    this.listeners.add(listener);
    return () => this.listeners.delete(listener);
  }

  /* ----------------------------------------------------- row primitives */

  private createRow(input: {
    base: number | null;
    extra: ExtraMeta | null;
    mailboxKey: string | null;
    mailboxKeys?: string[];
    flags: ProviderMessageFlags;
    receivedAt: number;
    threadKey: string;
  }): RowState {
    const folder =
      this.model === 'folders' ? this.mailboxes.get(input.mailboxKey ?? '') : undefined;
    if (this.model === 'folders' && !folder)
      throw new ProviderError('not_found', 'Mailbox not found');
    const row = this.nextRow++;
    let key: string;
    let uid: number | null = null;
    let mailboxKeys: string[];
    if (this.model === 'labels' || !folder) {
      key = this.labelKeyFor(row);
      mailboxKeys = input.mailboxKeys ?? (input.mailboxKey ? [input.mailboxKey] : []);
    } else {
      uid = folder.uidNext++;
      key = this.folderKeyFor(folder.key, folder.uidValidity, uid);
      mailboxKeys = [folder.key];
    }
    const s = this.append({ t: 'add', row });
    const state: RowState = {
      row,
      key,
      base: input.base,
      extra: input.extra,
      mailboxKeys,
      flags: { ...input.flags },
      receivedAt: input.receivedAt,
      createdSeq: s,
      removed: false,
      threadKey: input.threadKey,
      uid,
    };
    this.touched.set(row, state);
    this.keyIndex.set(key, row);
    const mid = this.metaOf(state).headers.messageId;
    if (this.threadIndex && mid) this.threadIndex.set(mid, state.threadKey);
    return state;
  }

  /** Removes a row. `silent` skips the log entry (used when a mailbox reset already announced it). */
  private removeRow(r: RowState, silent = false): void {
    const stored = this.touch(r.row);
    if (!stored) return;
    stored.removed = true;
    this.keyIndex.delete(stored.key);
    if (stored.row >= this.baseCount) {
      this.touched.delete(stored.row);
    } else {
      // Seeded rows keep a tombstone so they are not re-derived.
      stored.extra = null;
    }
    if (!silent) this.append({ t: 'remove', key: stored.key });
  }

  private setFlags(r: RowState, add: readonly string[], remove: readonly string[]): boolean {
    const next = { ...r.flags };
    for (const f of add) if (f in next) next[f as keyof ProviderMessageFlags] = true;
    for (const f of remove) if (f in next) next[f as keyof ProviderMessageFlags] = false;
    if (packFlags(next) === packFlags(r.flags)) return false;
    const stored = this.touch(r.row) as RowState;
    stored.flags = next;
    this.append({ t: 'flags', row: r.row });
    return true;
  }

  private changeLabels(r: RowState, add: readonly string[], remove: readonly string[]): boolean {
    const has = new Set(r.mailboxKeys);
    const added = add.filter((k) => !has.has(k) && !remove.includes(k));
    const removed = remove.filter((k) => has.has(k));
    if (added.length === 0 && removed.length === 0) return false;
    const stored = this.touch(r.row) as RowState;
    stored.mailboxKeys = [...stored.mailboxKeys.filter((k) => !removed.includes(k)), ...added];
    this.append({ t: 'labels', row: r.row, add: added, remove: removed });
    return true;
  }

  /** Folders model: move a copy into another folder; the message gets a new key. */
  private moveRow(r: RowState, toKey: string): RowState {
    const copy = this.copyRow(r, toKey);
    this.removeRow(r);
    return copy;
  }

  private copyRow(r: RowState, toKey: string): RowState {
    return this.createRow({
      base: r.base,
      extra: r.extra,
      mailboxKey: toKey,
      flags: r.flags,
      receivedAt: r.receivedAt,
      threadKey: r.threadKey,
    });
  }

  /* ---------------------------------------------------------- mutations */

  /**
   * Applies a mutation with the provider's semantics and returns per-item
   * outcomes. Throws ProviderError for whole-request problems (unknown or
   * unusable target mailbox, unsupported operation for the model).
   */
  applyMutation(
    mutation: ProviderMutation,
    failItem: ((key: string, index: number) => ProviderError['category'] | null) | null = null,
  ): MutationOutcome {
    const resolveTarget = (key: string): MailboxState => {
      const mb = this.mailboxes.get(key);
      if (!mb) throw new ProviderError('not_found', 'Target mailbox not found');
      if (!mb.selectable) throw new ProviderError('permanent', 'Target mailbox is not selectable');
      return mb;
    };
    const requireRole = (role: MailboxRole): string => {
      const key = this.roleKey(role);
      if (!key) throw new ProviderError('unsupported', `This account has no ${role} mailbox`);
      return key;
    };

    let apply: (r: RowState) => MutationItemOutcome;
    const outcome = (r: RowState, changed: boolean): MutationItemOutcome => ({
      key: r.key,
      status: changed ? 'applied' : 'noop',
    });
    const moved = (r: RowState, to: string): MutationItemOutcome => {
      if (r.mailboxKeys[0] === to) return { key: r.key, status: 'noop' };
      const copy = this.moveRow(r, to);
      return { key: r.key, status: 'applied', newKey: copy.key, newMailboxKey: to };
    };

    if (this.model === 'labels') {
      const INBOX = requireRole('inbox');
      const TRASH = this.roleKey('trash');
      const SPAM = this.roleKey('junk');
      const sys = [TRASH, SPAM].filter((k): k is string => k !== undefined);
      const protectedKeys = [this.roleKey('sent'), this.roleKey('drafts')].filter(
        (k): k is string => k !== undefined,
      );
      switch (mutation.type) {
        case 'set_flags':
          apply = (r) => outcome(r, this.setFlags(r, mutation.add, mutation.remove));
          break;
        case 'archive':
          apply = (r) => outcome(r, this.changeLabels(r, [], [INBOX]));
          break;
        case 'restore_to_inbox':
          apply = (r) => outcome(r, this.changeLabels(r, [INBOX], sys));
          break;
        case 'trash': {
          const t = requireRole('trash');
          apply = (r) =>
            outcome(r, this.changeLabels(r, [t], [INBOX, ...sys.filter((k) => k !== t)]));
          break;
        }
        case 'spam': {
          const s = requireRole('junk');
          apply = (r) =>
            outcome(r, this.changeLabels(r, [s], [INBOX, ...sys.filter((k) => k !== s)]));
          break;
        }
        case 'move': {
          const target = resolveTarget(mutation.toMailboxKey);
          if (protectedKeys.includes(target.key)) {
            throw new ProviderError('permanent', 'Messages cannot be moved into this system label');
          }
          apply = (r) =>
            outcome(
              r,
              target.key === INBOX
                ? this.changeLabels(r, [INBOX], sys)
                : this.changeLabels(
                    r,
                    [target.key],
                    [INBOX, ...sys.filter((k) => k !== target.key)],
                  ),
            );
          break;
        }
        case 'add_mailbox': {
          const target = resolveTarget(mutation.mailboxKey);
          if (protectedKeys.includes(target.key)) {
            throw new ProviderError('permanent', 'This system label cannot be added');
          }
          apply = (r) => outcome(r, this.changeLabels(r, [target.key], []));
          break;
        }
        case 'remove_mailbox': {
          const target = resolveTarget(mutation.mailboxKey);
          if (protectedKeys.includes(target.key)) {
            throw new ProviderError('permanent', 'This system label cannot be removed');
          }
          apply = (r) => outcome(r, this.changeLabels(r, [], [target.key]));
          break;
        }
      }
    } else {
      switch (mutation.type) {
        case 'set_flags':
          apply = (r) => outcome(r, this.setFlags(r, mutation.add, mutation.remove));
          break;
        case 'archive': {
          const to = requireRole('archive');
          apply = (r) => moved(r, to);
          break;
        }
        case 'restore_to_inbox': {
          const to = requireRole('inbox');
          apply = (r) => moved(r, to);
          break;
        }
        case 'trash': {
          const to = requireRole('trash');
          apply = (r) => moved(r, to);
          break;
        }
        case 'spam': {
          const to = requireRole('junk');
          apply = (r) => moved(r, to);
          break;
        }
        case 'move': {
          const to = resolveTarget(mutation.toMailboxKey).key;
          apply = (r) => moved(r, to);
          break;
        }
        case 'add_mailbox': {
          const to = resolveTarget(mutation.mailboxKey).key;
          apply = (r) => {
            if (r.mailboxKeys[0] === to) return { key: r.key, status: 'noop' };
            const copy = this.copyRow(r, to);
            return { key: r.key, status: 'applied', newKey: copy.key, newMailboxKey: to };
          };
          break;
        }
        case 'remove_mailbox':
          // Removing a folder copy would mean expunging it: destructive, never substituted.
          throw new ProviderError('unsupported', 'Folders cannot remove a message from a mailbox');
      }
    }

    const items: MutationItemOutcome[] = [];
    mutation.keys.forEach((key, index) => {
      const r = this.rowByKey(key);
      if (!r) {
        items.push({ key, status: 'not_found' });
        return;
      }
      const injected = failItem?.(key, index) ?? null;
      if (injected) {
        items.push({
          key,
          status: 'failed',
          error: { category: injected, message: 'Injected item failure' },
        });
        return;
      }
      items.push(apply(r));
    });
    if (items.some((i) => i.status === 'applied')) this.changed();
    return { items };
  }

  /* ----------------------------------------------- append / drafts / send */

  private ensureThreadIndex(): Map<string, string> {
    if (!this.threadIndex) {
      const idx = new Map<string, string>();
      for (const r of this.rows()) {
        const mid = this.metaOf(r).headers.messageId;
        if (mid && !idx.has(mid)) idx.set(mid, r.threadKey);
      }
      this.threadIndex = idx;
    }
    return this.threadIndex;
  }

  private threadFor(headers: HeaderMetadata, salt: string): string {
    const idx = this.ensureThreadIndex();
    for (const id of [headers.inReplyTo, ...[...headers.references].reverse()]) {
      if (id) {
        const t = idx.get(id);
        if (t) return t;
      }
    }
    return `t${stableHash(`${this.dataset.seed}:new:${headers.messageId ?? ''}:${salt}`, 16)}`;
  }

  /** Stores a message given as raw bytes into a mailbox (APPEND / messages.insert). */
  async appendRaw(
    raw: Uint8Array,
    mailboxKey: string,
    flags: Partial<ProviderMessageFlags> = {},
    receivedAt?: number,
    extraLabels: string[] = [],
  ): Promise<RowState> {
    if (!this.mailboxes.has(mailboxKey)) throw new ProviderError('not_found', 'Mailbox not found');
    const bytes = raw.slice();
    const meta = await parseMetadata(bytes);
    const extra: ExtraMeta = {
      raw: bytes,
      headers: meta.headers,
      snippet: meta.snippet,
      hasAttachments: meta.hasAttachments,
    };
    const state = this.createRow({
      base: null,
      extra,
      mailboxKey,
      mailboxKeys:
        this.model === 'labels'
          ? [mailboxKey, ...extraLabels.filter((k) => k !== mailboxKey)]
          : undefined,
      flags: { ...NO_FLAGS, ...flags },
      receivedAt: receivedAt ?? this.clock.now(),
      threadKey: this.threadFor(meta.headers, String(this.nextRow)),
    });
    this.changed();
    return state;
  }

  async saveDraft(raw: Uint8Array, replaceKey: string | null): Promise<RowState> {
    const drafts = this.roleKey('drafts');
    if (!drafts) throw new ProviderError('unsupported', 'This account has no drafts mailbox');
    const state = await this.appendRaw(raw, drafts, { seen: true, draft: true });
    if (replaceKey !== null) {
      const old = this.rowByKey(replaceKey);
      if (old && this.isDraft(old)) {
        this.removeRow(old);
        this.changed();
      }
    }
    return state;
  }

  isDraft(r: RowState): boolean {
    const drafts = this.roleKey('drafts');
    return r.flags.draft || (drafts !== undefined && r.mailboxKeys.includes(drafts));
  }

  /** Deletes a draft. Unknown keys are a no-op; deleting a non-draft is refused. */
  deleteDraft(key: string): void {
    const r = this.rowByKey(key);
    if (!r) return;
    if (!this.isDraft(r)) throw new ProviderError('permanent', 'Not a draft');
    this.removeRow(r);
    this.changed();
  }

  /**
   * Accepts a message for delivery and records it in the sent log. A labels
   * provider saves the Sent copy itself; a folders provider does not.
   */
  async submit(input: {
    raw: Uint8Array;
    envelope: { from: string; to: string[] };
    identityKey: string;
    messageId: string;
    outcome: 'accepted' | 'ambiguous';
  }): Promise<SentRecord> {
    const head = Buffer.from(input.raw.slice(0, 64 * 1024)).toString('latin1');
    const headerBlock = head.split(/\r?\n\r?\n/, 1)[0] ?? '';
    const record: SentRecord = {
      id: this.nextSentId++,
      at: this.clock.now(),
      messageId: input.messageId,
      envelope: { from: input.envelope.from, to: [...input.envelope.to] },
      identityKey: input.identityKey,
      rawHadBccHeader: /^bcc:/im.test(headerBlock),
      outcome: input.outcome,
      raw: input.raw.slice(),
    };
    this.sent.push(record);
    if (this.model === 'labels') {
      const sentKey = this.roleKey('sent');
      if (sentKey) await this.appendRaw(input.raw, sentKey, { seen: true });
      else this.changed();
    } else {
      this.changed();
    }
    return record;
  }

  /* ================================================== control API (tests) */

  /** Messages the provider accepted for delivery, oldest first. */
  get sentLog(): readonly SentRecord[] {
    return this.sent;
  }

  /** Delivers a new message as if it arrived from outside. Returns its key. */
  async deliver(input: DeliverInput, options: DeliverOptions = {}): Promise<string> {
    const target = options.mailboxKey ?? this.roleKey('inbox');
    if (!target) throw new Error('mock server has no inbox');
    let raw: Uint8Array;
    if (input instanceof Uint8Array) raw = input;
    else if ('raw' in input && typeof input.raw === 'function') raw = input.raw();
    else {
      const simple = input as {
        from: { name: string | null; address: string };
        subject: string;
        text: string;
        messageId?: string;
      };
      const now = this.clock.now();
      raw = await composeMessage({
        messageId:
          simple.messageId ??
          `<delivered-${stableHash(`${this.dataset.seed}:${this.seq}:${simple.subject}`, 16)}@mail.example>`,
        date: now,
        from: simple.from,
        to: [this.dataset.owner],
        subject: simple.subject,
        text: simple.text,
      });
    }
    const row = await this.appendRaw(raw, target, options.flags ?? {}, options.receivedAt);
    return row.key;
  }

  /** Changes flags as another client would. */
  setFlagsExternally(
    keys: string[],
    add: Array<keyof ProviderMessageFlags>,
    remove: Array<keyof ProviderMessageFlags> = [],
  ): MutationOutcome {
    const items: MutationItemOutcome[] = keys.map((key) => {
      const r = this.rowByKey(key);
      if (!r) return { key, status: 'not_found' };
      return { key, status: this.setFlags(r, add, remove) ? 'applied' : 'noop' };
    });
    if (items.some((i) => i.status === 'applied')) this.changed();
    return { items };
  }

  /** Applies any mutation as another client would (moves, labels, archive, ...). */
  mutateExternally(mutation: ProviderMutation): MutationOutcome {
    return this.applyMutation(mutation);
  }

  /** Permanently removes messages (another client emptied the trash / expunged). */
  expunge(keys: string[]): number {
    let n = 0;
    for (const key of keys) {
      const r = this.rowByKey(key);
      if (r) {
        this.removeRow(r);
        n++;
      }
    }
    if (n > 0) this.changed();
    return n;
  }

  /** Keys of live messages whose Message-ID header equals `messageId`. */
  findKeysByMessageId(messageId: string): string[] {
    const out: string[] = [];
    for (const r of this.rows())
      if (this.metaOf(r).headers.messageId === messageId) out.push(r.key);
    return out;
  }

  /** Every live message as provider metadata (for assertions). */
  allMessages(): ProviderMessage[] {
    return [...this.rows()].map((r) => this.toProviderMessage(r));
  }

  createMailbox(name: string, parentKey: string | null = null): string {
    const parent = parentKey ? this.mailboxes.get(parentKey) : undefined;
    if (parentKey && !parent) throw new ProviderError('not_found', 'Parent mailbox not found');
    const key =
      this.model === 'labels' ? `Label_${this.nextMailboxOrd}` : `F${this.nextMailboxOrd}`;
    this.addMailboxState({
      key,
      kind: this.model === 'labels' ? 'label' : 'folder',
      role: null,
      name,
      path: [...(parent?.path ?? []), name],
      parentKey,
      logicalId: null,
      createdSeq: this.seq + 1,
    });
    this.append({ t: 'mailbox', key });
    this.changed();
    return key;
  }

  renameMailbox(key: string, name: string): void {
    const mb = this.mailboxes.get(key);
    if (!mb) throw new ProviderError('not_found', 'Mailbox not found');
    mb.name = name;
    mb.path = [...mb.path.slice(0, -1), name];
    this.append({ t: 'mailbox', key });
    for (const child of this.mailboxes.values()) {
      if (child.parentKey === key) {
        child.path = [...mb.path, child.name];
        this.append({ t: 'mailbox', key: child.key });
      }
    }
    this.changed();
  }

  /**
   * Deletes a user mailbox. Labels: the label disappears from its messages
   * (announced by mailbox_remove). Folders: the folder and the copies in it are
   * gone (each announced by message_remove).
   */
  deleteMailbox(key: string): void {
    const mb = this.mailboxes.get(key);
    if (!mb) throw new ProviderError('not_found', 'Mailbox not found');
    if (mb.role !== null)
      throw new ProviderError('permanent', 'System mailboxes cannot be deleted');
    for (const r of [...this.rows()]) {
      if (!r.mailboxKeys.includes(key)) continue;
      if (this.model === 'labels') {
        const stored = this.touch(r.row) as RowState;
        stored.mailboxKeys = stored.mailboxKeys.filter((k) => k !== key);
      } else {
        this.removeRow(r);
      }
    }
    this.mailboxes.delete(key);
    for (const child of this.mailboxes.values())
      if (child.parentKey === key) child.parentKey = null;
    this.append({ t: 'mailbox_remove', key });
    this.changed();
  }

  /**
   * Folders model: UIDVALIDITY-style reset. Every key in the folder becomes
   * invalid; the messages reappear under new keys.
   */
  resetMailbox(key: string): void {
    if (this.model !== 'folders')
      throw new ProviderError('unsupported', 'Only folders have a UIDVALIDITY');
    const mb = this.mailboxes.get(key);
    if (!mb) throw new ProviderError('not_found', 'Mailbox not found');
    const inFolder = [...this.rows()].filter((r) => r.mailboxKeys[0] === key);
    mb.uidValidity += 1;
    mb.uidNext = this.baseCount + 1;
    this.append({ t: 'mailbox_reset', key });
    for (const r of inFolder) {
      const snapshot = { ...r };
      this.removeRow(r, true);
      this.createRow({
        base: snapshot.base,
        extra: snapshot.extra,
        mailboxKey: key,
        flags: snapshot.flags,
        receivedAt: snapshot.receivedAt,
        threadKey: snapshot.threadKey,
      });
    }
    this.changed();
  }

  /** Every previously issued cursor becomes invalid (history expired). */
  expireCursors(): void {
    this.epoch++;
    this.changed();
  }

  revokeCredentials(): void {
    this.revoked = true;
    this.changed();
  }

  restoreCredentials(): void {
    this.revoked = false;
    this.changed();
  }

  /* ------------------------------------------------------------ live demo */

  /**
   * Delivers a new synthetic message now and then, on the server clock.
   * Deterministic under a VirtualClock. Returns a stop function.
   */
  startLiveDemo(
    options: { meanIntervalMs?: number; maxMessages?: number; persona?: Persona } = {},
  ): () => void {
    const mean = options.meanIntervalMs ?? 5 * 60_000;
    const max = options.maxMessages ?? Infinity;
    const persona = options.persona ?? this.dataset.persona;
    this.liveRunning = true;
    let delivered = 0;
    const schedule = () => {
      if (!this.liveRunning || delivered >= max) return;
      const jitter =
        0.5 +
        parseInt(stableHash(`${this.dataset.seed}:live-delay:${this.liveCounter}`, 6), 16) /
          0xffffff;
      this.liveTimer = this.clock.setTimer(Math.round(mean * jitter), () => {
        const n = this.liveCounter++;
        const at = this.clock.now();
        delivered++;
        // Deliveries are serialised in firing order so the result is deterministic.
        this.liveChain = this.liveChain
          .then(() => liveDemoMessage({ persona, seed: this.dataset.seed, n, now: at }))
          .then((m) => this.deliver(m.raw(), { receivedAt: at }))
          .then(
            () => undefined,
            () => undefined,
          );
        schedule();
      });
    };
    schedule();
    return () => this.stopLiveDemo();
  }

  /** Resolves once every pending live-demo delivery has been stored. */
  async idle(): Promise<void> {
    let current: Promise<void>;
    do {
      current = this.liveChain;
      await current;
    } while (current !== this.liveChain);
  }

  stopLiveDemo(): void {
    this.liveRunning = false;
    if (this.liveTimer) this.clock.clearTimer(this.liveTimer);
    this.liveTimer = null;
  }

  /* ---------------------------------------------------------- durability */

  private configId() {
    return {
      dataset: this.dataset.name,
      persona: this.dataset.persona,
      seed: this.dataset.seed,
      now: this.dataset.now,
      size: this.baseCount,
      model: this.model,
    };
  }

  /** Compact JSON of everything that is not re-derivable from the seed. */
  snapshot(): string {
    const rows: ServerSnapshot['rows'] = [];
    const ordered = [...this.touched.values()].sort((a, b) => a.row - b.row);
    for (const r of ordered) {
      if (r.removed) {
        rows.push({ row: r.row, tomb: true });
        continue;
      }
      rows.push({
        row: r.row,
        key: r.key,
        base: r.base,
        extra: r.extra
          ? {
              raw: toB64(r.extra.raw),
              headers: r.extra.headers,
              snippet: r.extra.snippet,
              hasAttachments: r.extra.hasAttachments,
            }
          : null,
        mailboxKeys: r.mailboxKeys,
        flags: packFlags(r.flags),
        receivedAt: r.receivedAt,
        createdSeq: r.createdSeq,
        threadKey: r.threadKey,
        uid: r.uid,
      });
    }
    const snap: ServerSnapshot = {
      v: 1,
      config: this.configId(),
      epoch: this.epoch,
      seq: this.seq,
      logStart: this.logStart,
      nextRow: this.nextRow,
      nextMailboxOrd: this.nextMailboxOrd,
      nextSentId: this.nextSentId,
      liveCounter: this.liveCounter,
      mailboxes: this.mailboxStates(),
      rows,
      log: this.log,
      sent: this.sent.map((s) => ({ ...s, raw: toB64(s.raw) })),
    };
    return JSON.stringify(snap);
  }

  /** Replaces the mutable state with a snapshot taken from a server over the same dataset and model. */
  restore(snapshot: string): void {
    let parsedJson: unknown;
    try {
      parsedJson = JSON.parse(snapshot);
    } catch {
      throw new Error('Mock server snapshot is not valid JSON');
    }
    const parsed = ServerSnapshot.safeParse(parsedJson);
    if (!parsed.success) throw new Error('Mock server snapshot failed validation');
    const snap = parsed.data;
    const expected = this.configId();
    for (const k of Object.keys(expected) as Array<keyof typeof expected>) {
      if (snap.config[k] !== expected[k]) {
        throw new Error(`Mock server snapshot belongs to a different configuration (${k})`);
      }
    }
    this.epoch = snap.epoch;
    this.seq = snap.seq;
    this.logStart = snap.logStart;
    this.nextRow = snap.nextRow;
    this.nextMailboxOrd = snap.nextMailboxOrd;
    this.nextSentId = snap.nextSentId;
    this.liveCounter = snap.liveCounter;
    this.mailboxes = new Map(snap.mailboxes.map((m) => [m.key, { ...m }]));
    this.touched = new Map();
    this.keyIndex = new Map();
    this.threadIndex = null;
    for (const r of snap.rows) {
      if ('tomb' in r) {
        if (r.row >= this.baseCount) continue;
        const base = this.baseRow(r.row);
        this.touched.set(r.row, { ...base, removed: true });
        continue;
      }
      const state: RowState = {
        row: r.row,
        key: r.key,
        base: r.base,
        extra: r.extra
          ? {
              raw: fromB64(r.extra.raw),
              headers: r.extra.headers,
              snippet: r.extra.snippet,
              hasAttachments: r.extra.hasAttachments,
            }
          : null,
        mailboxKeys: r.mailboxKeys,
        flags: unpackFlags(r.flags),
        receivedAt: r.receivedAt,
        createdSeq: r.createdSeq,
        removed: false,
        threadKey: r.threadKey,
        uid: r.uid,
      };
      this.touched.set(r.row, state);
      this.keyIndex.set(state.key, r.row);
    }
    this.log = snap.log.map((e) => ({ ...e }));
    this.sent = snap.sent.map((s) => ({ ...s, raw: fromB64(s.raw) }));
  }
}
