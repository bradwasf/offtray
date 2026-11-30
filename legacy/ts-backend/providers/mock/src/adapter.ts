/**
 * MockProvider: a ProviderAdapter over a MockMailServer. It behaves like a
 * real adapter: it must be connected, honours abort signals, validates
 * cursors, reports capabilities that match the server's mailbox model, maps
 * provider state to SyncChanges, appends Sent copies only where the provider
 * does not, and never touches the network.
 */
import {
  type MutationOutcome,
  type ProviderAdapter,
  type ProviderCapabilities,
  ProviderError,
  type ProviderIdentity,
  type ProviderMailbox,
  type ProviderMutation,
  type SaveDraftRequest,
  type SendOutcome,
  type SendRequest,
  type SyncBatch,
  type SyncChange,
  type SyncRequest,
  type TlsInfo,
} from '@shm/contracts';
import { Random } from '@shm/testing';
import { abortReason, sleep } from './clock';
import {
  type CursorState,
  decodeCursor,
  encodeCursor,
  type HistoryCursorState,
  type InitialCursorState,
} from './cursor';
import type { ProviderOperation } from './failures';
import type { MockMailServer } from './server';
import type { LogEntry, RowState } from './types';

const ADDRESS_RE = /^[^\s@<>()",;]+@[^\s@<>()",;]+$/;

export class MockProvider implements ProviderAdapter {
  readonly kind = 'mock' as const;
  private connected = false;
  /** Highest log sequence this adapter has reported, for waitForChanges. */
  private reportedSeq = -1;
  private readonly waiters = new Set<() => void>();

  constructor(readonly server: MockMailServer) {}

  capabilities(): ProviderCapabilities {
    const s = this.server;
    const labels = s.model === 'labels';
    return {
      mailboxModel: s.model,
      nativeThreads: labels,
      archive: labels ? true : s.roleKey('archive') !== undefined,
      trash: s.roleKey('trash') !== undefined,
      spam: s.roleKey('junk') !== undefined,
      move: true,
      copy: !labels,
      star: true,
      serverDrafts: s.roleKey('drafts') !== undefined,
      serverSearch: false,
      push: true,
      automaticSentCopy: labels,
      createMailbox: false,
      sendAs: true,
      incrementalSync: labels ? 'history' : 'uid-poll',
    };
  }

  async connect(signal: AbortSignal): Promise<void> {
    await this.gate('connect', signal, false);
    this.connected = true;
  }

  disconnect(): Promise<void> {
    this.connected = false;
    for (const wake of [...this.waiters]) wake();
    this.waiters.clear();
    return Promise.resolve();
  }

  tlsInfo(): TlsInfo | null {
    // No network connection exists, so there is no TLS to report.
    return null;
  }

  async listMailboxes(signal: AbortSignal): Promise<ProviderMailbox[]> {
    await this.gate('listMailboxes', signal);
    return this.server.listMailboxes();
  }

  async listIdentities(signal: AbortSignal): Promise<ProviderIdentity[]> {
    await this.gate('listIdentities', signal);
    return this.server.listIdentities();
  }

  /* ----------------------------------------------------------------- sync */

  async *sync(request: SyncRequest, signal: AbortSignal): AsyncGenerator<SyncBatch> {
    const failure = await this.gate('sync', signal);
    const s = this.server;
    let state: CursorState;
    if (request.cursor === null) {
      state = {
        v: 1,
        e: s.cursorEpoch,
        p: 'i',
        b: s.headSeq,
        r: -1,
        d: 0,
        mk: 0,
        sn: request.since,
      };
    } else {
      state = decodeCursor(request.cursor);
      if (state.e !== s.cursorEpoch) {
        throw new ProviderError('invalid_cursor', 'Sync cursor has expired', {
          diagnostic: 'epoch',
        });
      }
    }
    const batchSize = Math.max(1, Math.floor(request.batchSize));
    const total = state.p === 'i' ? this.countInitial(state) : null;
    let yielded = 0;

    for (;;) {
      if (signal.aborted) throw abortReason(signal);
      if (s.credentialsRevoked) throw new ProviderError('auth', 'Credentials were revoked');
      if (failure?.afterBatches !== undefined && yielded >= failure.afterBatches)
        throw failure.error;

      let changes: SyncChange[];
      let next: CursorState;
      let progress: SyncBatch['progress'] = null;
      if (state.p === 'i') {
        ({ changes, next } = this.initialBatch(state, batchSize));
        if (next.p === 'i') progress = { done: next.d, total };
        else progress = { done: total ?? state.d, total };
        if (changes.length === 0 && next.p === 'h') {
          // Nothing left of the initial pass: continue straight into history.
          state = next;
          continue;
        }
      } else {
        const inc = this.incrementalBatch(state, batchSize);
        if (inc === null) return;
        ({ changes, next } = inc);
      }
      state = next;
      this.reportedSeq = Math.max(this.reportedSeq, state.p === 'h' ? state.s : state.b);
      yield { changes, cursor: encodeCursor(state), progress };
      yielded++;
      // Give an abort raised by the consumer a chance to land before more work.
      await Promise.resolve();
    }
  }

  private countInitial(state: InitialCursorState): number {
    let n = state.d;
    for (const r of this.server.rowsAfter(state.r, state.b)) {
      if (state.sn === null || r.receivedAt >= state.sn) n++;
    }
    return n;
  }

  private initialBatch(
    state: InitialCursorState,
    batchSize: number,
  ): { changes: SyncChange[]; next: CursorState } {
    const s = this.server;
    const changes: SyncChange[] = [];
    let mk = state.mk;
    const announced = new Set<string>();
    for (const mb of s.mailboxStates()) {
      if (mb.ord <= mk) {
        announced.add(mb.key);
        continue;
      }
      if (mb.createdSeq > state.b) continue;
      if (changes.length >= batchSize) return { changes, next: { ...state, mk } };
      changes.push({ type: 'mailbox_upsert', mailbox: s.toProviderMailbox(mb) });
      announced.add(mb.key);
      mk = mb.ord;
    }
    let r = state.r;
    let d = state.d;
    const it = s.rowsAfter(r, state.b);
    for (;;) {
      const step = it.next();
      if (step.done) {
        return { changes, next: { v: 1, e: state.e, p: 'h', s: state.b, sn: state.sn } };
      }
      const row: RowState = step.value;
      if (state.sn !== null && row.receivedAt < state.sn) {
        r = row.row;
        continue;
      }
      if (changes.length >= batchSize) break;
      // A label created after the baseline is announced before the first message that uses it.
      for (const key of row.mailboxKeys) {
        if (announced.has(key)) continue;
        const mb = s.mailbox(key);
        if (mb && changes.length < batchSize) {
          changes.push({ type: 'mailbox_upsert', mailbox: s.toProviderMailbox(mb) });
          announced.add(key);
        }
      }
      changes.push({ type: 'message_upsert', message: s.toProviderMessage(row) });
      r = row.row;
      d++;
    }
    return { changes, next: { ...state, r, d, mk } };
  }

  private incrementalBatch(
    state: HistoryCursorState,
    batchSize: number,
  ): { changes: SyncChange[]; next: CursorState } | null {
    const s = this.server;
    if (state.s < s.logFloor || state.s > s.headSeq) {
      throw new ProviderError('invalid_cursor', 'Sync history is no longer available', {
        diagnostic: 'history',
      });
    }
    const entries = s.logAfter(state.s);
    if (entries.length === 0) return null;
    const changes: SyncChange[] = [];
    let last = state.s;
    for (const entry of entries) {
      if (changes.length >= batchSize) break;
      const change = this.toChange(entry, state.sn);
      if (change) changes.push(change);
      last = entry.s;
    }
    return { changes: this.applyChaos(changes, last), next: { ...state, s: last } };
  }

  private toChange(entry: LogEntry, since: number | null): SyncChange | null {
    const s = this.server;
    const old = (row: RowState) => since !== null && row.receivedAt < since;
    switch (entry.t) {
      case 'add': {
        const row = s.rowAt(entry.row);
        return row && !old(row)
          ? { type: 'message_upsert', message: s.toProviderMessage(row) }
          : null;
      }
      case 'flags': {
        const row = s.rowAt(entry.row);
        return row && !old(row)
          ? { type: 'message_flags', key: row.key, flags: { ...row.flags } }
          : null;
      }
      case 'labels': {
        const row = s.rowAt(entry.row);
        return row && !old(row)
          ? {
              type: 'message_mailboxes',
              key: row.key,
              add: [...entry.add],
              remove: [...entry.remove],
            }
          : null;
      }
      case 'remove':
        return { type: 'message_remove', key: entry.key };
      case 'mailbox': {
        const mb = s.mailbox(entry.key);
        return mb ? { type: 'mailbox_upsert', mailbox: s.toProviderMailbox(mb) } : null;
      }
      case 'mailbox_remove':
        return { type: 'mailbox_remove', mailboxKey: entry.key };
      case 'mailbox_reset':
        return { type: 'mailbox_reset', mailboxKey: entry.key };
    }
  }

  /** Optional duplicate/reordered delivery to exercise engine robustness. Deterministic per batch. */
  private applyChaos(changes: SyncChange[], seq: number): SyncChange[] {
    const { duplicate, reorder } = this.server.chaos;
    if ((!duplicate && !reorder) || changes.length === 0) return changes;
    const rng = new Random(`${this.server.dataset.seed}:chaos:${seq}`);
    let out = changes;
    if (duplicate) out = out.flatMap((c) => (rng.chance(0.5) ? [c, c] : [c]));
    if (reorder) out = rng.shuffle(out);
    return out;
  }

  /* -------------------------------------------------------------- content */

  async fetchRaw(key: string, signal: AbortSignal): Promise<Uint8Array> {
    await this.gate('fetchRaw', signal);
    const row = this.server.rowByKey(key);
    if (!row) throw new ProviderError('not_found', 'Message not found');
    // Reading never changes flags (BODY.PEEK / format=raw semantics).
    return this.server.rawOf(row);
  }

  async mutate(mutation: ProviderMutation, signal: AbortSignal): Promise<MutationOutcome> {
    await this.gate('mutate', signal);
    const caps = this.capabilities();
    const unsupported = (what: string) =>
      new ProviderError('unsupported', `This account does not support ${what}`);
    switch (mutation.type) {
      case 'set_flags':
        if (!caps.star && [...mutation.add, ...mutation.remove].includes('flagged'))
          throw unsupported('stars');
        break;
      case 'archive':
        if (!caps.archive) throw unsupported('archive');
        break;
      case 'trash':
        if (!caps.trash) throw unsupported('trash');
        break;
      case 'spam':
        if (!caps.spam) throw unsupported('spam');
        break;
      case 'move':
        if (!caps.move) throw unsupported('move');
        break;
      case 'add_mailbox':
        if (caps.mailboxModel === 'folders' && !caps.copy) throw unsupported('copy');
        break;
      case 'remove_mailbox':
        if (caps.mailboxModel === 'folders') throw unsupported('removing a folder membership');
        break;
      case 'restore_to_inbox':
        break;
    }
    if (mutation.keys.length === 0) return { items: [] };
    return this.server.applyMutation(mutation, this.server.failures.partialFailureFor());
  }

  async saveDraft(request: SaveDraftRequest, signal: AbortSignal): Promise<{ key: string }> {
    await this.gate('saveDraft', signal);
    if (!this.capabilities().serverDrafts)
      throw new ProviderError('unsupported', 'No server drafts');
    const row = await this.server.saveDraft(request.raw, request.replaceKey);
    return { key: row.key };
  }

  async deleteDraft(key: string, signal: AbortSignal): Promise<void> {
    await this.gate('deleteDraft', signal);
    if (!this.capabilities().serverDrafts)
      throw new ProviderError('unsupported', 'No server drafts');
    this.server.deleteDraft(key);
  }

  async send(request: SendRequest, signal: AbortSignal): Promise<SendOutcome> {
    await this.gate('send', signal);
    const s = this.server;
    const reject = (message: string): SendOutcome => ({
      status: 'rejected',
      sentCopy: 'none',
      error: { category: 'permanent', message },
    });
    const identity = s.identity(request.identityKey);
    if (!identity) return reject('Unknown sending identity');
    if (!identity.providerConfirmed) return reject('This address is not confirmed for sending');
    if (request.envelope.from.toLowerCase() !== identity.address.toLowerCase()) {
      return reject('Envelope sender does not match the identity');
    }
    if (request.envelope.to.length === 0) return reject('No recipients');
    if (!request.envelope.to.every((a) => ADDRESS_RE.test(a)))
      return reject('Invalid recipient address');
    if (request.raw.length === 0) return reject('Empty message');
    if (signal.aborted) throw abortReason(signal);

    // From here on the provider has the message: abort no longer un-sends it.
    const ambiguous = s.failures.takeAmbiguousSend();
    await s.submit({
      raw: request.raw,
      envelope: request.envelope,
      identityKey: request.identityKey,
      messageId: request.messageId,
      outcome: ambiguous ? 'ambiguous' : 'accepted',
    });
    if (ambiguous) {
      return {
        status: 'unknown',
        sentCopy: 'none',
        error: {
          category: 'ambiguous',
          message: 'The connection dropped after the message was submitted',
        },
      };
    }
    let sentCopy: SendOutcome['sentCopy'] = 'none';
    if (s.model === 'labels') {
      sentCopy = s.roleKey('sent') !== undefined ? 'provider' : 'none';
    } else {
      const sentKey = s.roleKey('sent');
      if (sentKey !== undefined) {
        await s.appendRaw(request.raw, sentKey, { seen: true });
        sentCopy = 'appended';
      }
    }
    if (request.draftKey !== null) {
      try {
        s.deleteDraft(request.draftKey);
      } catch {
        // The send succeeded; a draft that cannot be removed is reconciled later.
      }
    }
    return { status: 'accepted', sentCopy };
  }

  /* ------------------------------------------------------------------ push */

  async waitForChanges(signal: AbortSignal): Promise<void> {
    await this.gate('waitForChanges', signal);
    if (!this.connected)
      throw new ProviderError('transient', 'Disconnected while waiting for changes');
    if (this.server.headSeq > this.reportedSeq) return;
    await new Promise<void>((resolve, reject) => {
      let unsubscribe = () => {};
      const finish = () => {
        unsubscribe();
        signal.removeEventListener('abort', onAbort);
        this.waiters.delete(wake);
      };
      const wake = () => {
        finish();
        if (this.connected) resolve();
        else reject(new ProviderError('transient', 'Disconnected while waiting for changes'));
      };
      const onAbort = () => {
        finish();
        reject(abortReason(signal));
      };
      unsubscribe = this.server.subscribe(() => {
        if (this.server.headSeq > this.reportedSeq || this.server.credentialsRevoked) wake();
      });
      this.waiters.add(wake);
      signal.addEventListener('abort', onAbort, { once: true });
    });
    if (this.server.credentialsRevoked) throw new ProviderError('auth', 'Credentials were revoked');
  }

  /* --------------------------------------------------------------- gating */

  private async gate(
    op: ProviderOperation,
    signal: AbortSignal,
    requireConnection = true,
  ): Promise<{ error: ProviderError; afterBatches?: number } | null> {
    if (signal.aborted) throw abortReason(signal);
    if (this.server.credentialsRevoked) {
      throw new ProviderError('auth', 'Credentials were revoked', { diagnostic: 'revoked' });
    }
    if (requireConnection && !this.connected) {
      throw new ProviderError('transient', 'Not connected', { diagnostic: 'not_connected' });
    }
    const latency = this.server.failures.latencyFor(op);
    if (latency > 0) await sleep(this.server.clock, latency, signal);
    const failure = this.server.failures.check(op);
    if (failure && failure.afterBatches === undefined) throw failure.error;
    return failure;
  }
}
