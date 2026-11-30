/**
 * A minimal client-side mirror that applies SyncChanges the way the engine
 * must, so conformance tests can assert on resulting state rather than on
 * one adapter's particular change encoding.
 */
import type {
  ProviderAdapter,
  ProviderMailbox,
  ProviderMessage,
  SyncBatch,
  SyncChange,
} from '@offtray/contracts';

export class Mirror {
  readonly messages = new Map<string, ProviderMessage>();
  readonly mailboxes = new Map<string, ProviderMailbox>();
  cursor: string | null = null;

  apply(change: SyncChange): void {
    switch (change.type) {
      case 'mailbox_upsert':
        this.mailboxes.set(change.mailbox.key, change.mailbox);
        break;
      case 'mailbox_remove':
        this.mailboxes.delete(change.mailboxKey);
        for (const m of this.messages.values()) {
          m.mailboxKeys = m.mailboxKeys.filter((k) => k !== change.mailboxKey);
        }
        break;
      case 'mailbox_reset':
        for (const [key, m] of this.messages)
          if (m.mailboxKeys.includes(change.mailboxKey)) this.messages.delete(key);
        break;
      case 'message_upsert':
        this.messages.set(change.message.key, structuredClone(change.message));
        break;
      case 'message_flags': {
        const m = this.messages.get(change.key);
        if (m) m.flags = { ...change.flags };
        break;
      }
      case 'message_mailboxes': {
        const m = this.messages.get(change.key);
        if (m) {
          const set = new Set(m.mailboxKeys);
          for (const k of change.remove) set.delete(k);
          for (const k of change.add) set.add(k);
          m.mailboxKeys = [...set];
        }
        break;
      }
      case 'message_remove':
        this.messages.delete(change.key);
        break;
    }
  }

  byMessageId(messageId: string): ProviderMessage[] {
    return [...this.messages.values()].filter((m) => m.headers.messageId === messageId);
  }

  roleKey(role: ProviderMailbox['role']): string | undefined {
    for (const mb of this.mailboxes.values()) if (mb.role === role) return mb.key;
    return undefined;
  }

  inRole(messageId: string, role: ProviderMailbox['role']): boolean {
    const key = this.roleKey(role);
    return (
      key !== undefined && this.byMessageId(messageId).some((m) => m.mailboxKeys.includes(key))
    );
  }
}

export interface SyncRun {
  batches: SyncBatch[];
  changes: SyncChange[];
  cursor: string | null;
}

/** Runs one `sync` call to completion, applying every batch to the mirror. */
export async function runSync(
  adapter: ProviderAdapter,
  mirror: Mirror,
  opts: {
    batchSize?: number;
    since?: number | null;
    cursor?: string | null;
    signal?: AbortSignal;
  } = {},
): Promise<SyncRun> {
  const batches: SyncBatch[] = [];
  const signal = opts.signal ?? new AbortController().signal;
  const cursor = opts.cursor === undefined ? mirror.cursor : opts.cursor;
  for await (const batch of adapter.sync(
    { cursor, since: opts.since ?? null, batchSize: opts.batchSize ?? 50 },
    signal,
  )) {
    batches.push(batch);
    for (const c of batch.changes) mirror.apply(c);
    mirror.cursor = batch.cursor;
  }
  return { batches, changes: batches.flatMap((b) => b.changes), cursor: mirror.cursor };
}
