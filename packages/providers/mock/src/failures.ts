/**
 * Failure injection for the mock provider: errors by operation with a chosen
 * category and Retry-After, "fail after N calls", latency, partial failure of
 * bulk mutations, failures in the middle of a sync stream, and ambiguous
 * sends (accepted by the provider, reported as unknown).
 */
import { type ErrorCategory, ProviderError } from '@shm/contracts';

export type ProviderOperation =
  | 'connect'
  | 'listMailboxes'
  | 'listIdentities'
  | 'sync'
  | 'fetchRaw'
  | 'mutate'
  | 'saveDraft'
  | 'deleteDraft'
  | 'send'
  | 'waitForChanges';

export interface FailureRule {
  /** Operation to fail, or `*` for every operation. */
  operation: ProviderOperation | '*';
  category: ErrorCategory;
  retryAfterMs?: number;
  /** Let this many matching calls succeed before failing. Default 0. */
  afterCalls?: number;
  /** How many calls fail once triggered. Default 1; `Infinity` for every call. */
  times?: number;
  /** `sync` only: yield this many batches successfully, then throw mid-stream. */
  afterBatches?: number;
  /** Redacted diagnostic attached to the error. */
  diagnostic?: string;
}

export interface PartialMutationFailure {
  /** Fail exactly these keys. */
  keys?: string[];
  /** Or fail every n-th item (1-based) of each bulk mutation. */
  every?: number;
  category: ErrorCategory;
  /** Number of mutate calls this applies to. Default 1. */
  times?: number;
}

interface ActiveRule extends FailureRule {
  id: number;
  seen: number;
  failed: number;
}

export class FailureInjector {
  private rules: ActiveRule[] = [];
  private latencies = new Map<ProviderOperation | '*', number>();
  private partial: Array<PartialMutationFailure & { used: number }> = [];
  private ambiguousSends = 0;
  private nextId = 1;
  /** Counts of calls per operation, for assertions. */
  readonly calls = new Map<ProviderOperation, number>();

  /** Adds a rule; returns a function that removes it. */
  inject(rule: FailureRule): () => void {
    const id = this.nextId++;
    this.rules.push({ ...rule, id, seen: 0, failed: 0 });
    return () => {
      this.rules = this.rules.filter((r) => r.id !== id);
    };
  }

  /** Delay every call of `operation` (or all, with `*`) by `ms` on the server clock. */
  setLatency(operation: ProviderOperation | '*', ms: number): void {
    if (ms <= 0) this.latencies.delete(operation);
    else this.latencies.set(operation, ms);
  }

  latencyFor(operation: ProviderOperation): number {
    return Math.max(this.latencies.get(operation) ?? 0, this.latencies.get('*') ?? 0);
  }

  failMutationItems(spec: PartialMutationFailure): void {
    this.partial.push({ ...spec, used: 0 });
  }

  /** The next `count` sends are accepted by the provider but reported as `unknown`. */
  ambiguousNextSend(count = 1): void {
    this.ambiguousSends += count;
  }

  clear(): void {
    this.rules = [];
    this.latencies.clear();
    this.partial = [];
    this.ambiguousSends = 0;
  }

  /** Called once per operation call. Returns the error to throw, or null. */
  check(operation: ProviderOperation): { error: ProviderError; afterBatches?: number } | null {
    this.calls.set(operation, (this.calls.get(operation) ?? 0) + 1);
    for (const rule of this.rules) {
      if (rule.operation !== '*' && rule.operation !== operation) continue;
      rule.seen++;
      if (rule.seen <= (rule.afterCalls ?? 0)) continue;
      if (rule.failed >= (rule.times ?? 1)) continue;
      rule.failed++;
      const error = new ProviderError(
        rule.category,
        `Injected ${rule.category} failure (${operation})`,
        {
          retryAfterMs: rule.retryAfterMs,
          diagnostic: rule.diagnostic ?? `injected:${operation}`,
        },
      );
      return { error, afterBatches: operation === 'sync' ? rule.afterBatches : undefined };
    }
    return null;
  }

  /** For one bulk mutation: returns a predicate telling whether item `index` (0-based) with `key` fails. */
  partialFailureFor(): ((key: string, index: number) => ErrorCategory | null) | null {
    const spec = this.partial.find((p) => p.used < (p.times ?? 1));
    if (!spec) return null;
    spec.used++;
    return (key, index) => {
      if (spec.keys?.includes(key)) return spec.category;
      if (spec.every !== undefined && spec.every > 0 && (index + 1) % spec.every === 0)
        return spec.category;
      return null;
    };
  }

  takeAmbiguousSend(): boolean {
    if (this.ambiguousSends <= 0) return false;
    this.ambiguousSends--;
    return true;
  }
}
