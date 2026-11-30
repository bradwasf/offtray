/**
 * Retry decisions for provider operations, from the `ErrorCategory` an
 * adapter reported. Pure and deterministic: randomness is injected.
 */
import type { ErrorCategory } from '@shm/contracts';

export interface RetryInput {
  /** Number of attempts already made that failed (0 for the first retry). */
  attempt: number;
  category: ErrorCategory;
  /** Provider-requested delay (Retry-After), when known. */
  retryAfterMs?: number | null;
  /** Uniform random source in [0, 1). Injected for determinism. */
  random: () => number;
}

export interface RetryPolicy {
  /** Base delay. Default 1 s. */
  baseMs: number;
  /** Upper bound of the exponential delay. Default 5 min. */
  capMs: number;
  /** Upper bound applied to a provider's Retry-After (a hostile or buggy server cannot park the account forever). Default 1 h. */
  maxRetryAfterMs: number;
  /** Attempts after which retrying stops. Default 12. */
  maxAttempts: number;
}

export const DEFAULT_RETRY_POLICY: Readonly<RetryPolicy> = Object.freeze({
  baseMs: 1_000,
  capMs: 5 * 60_000,
  maxRetryAfterMs: 60 * 60_000,
  maxAttempts: 12,
});

export type RetryDecision =
  /** Retry the same operation after `delayMs`. */
  | { action: 'retry'; delayMs: number }
  /** Provider state moved: reconcile (full resync for `invalid_cursor`) after `delayMs`, do not blindly repeat. */
  | { action: 'reconcile'; delayMs: number }
  /** Do not retry automatically. */
  | {
      action: 'stop';
      reason:
        'needs_reauth' | 'permanent' | 'unsupported' | 'ambiguous' | 'tls' | 'attempts_exhausted';
    };

const STOP: Partial<Record<ErrorCategory, Extract<RetryDecision, { action: 'stop' }>['reason']>> = {
  auth: 'needs_reauth',
  permanent: 'permanent',
  unsupported: 'unsupported',
  ambiguous: 'ambiguous',
  tls: 'tls',
};

function safeRandom(random: () => number): number {
  let r: number;
  try {
    r = random();
  } catch {
    return 0.5;
  }
  if (!Number.isFinite(r)) return 0.5;
  return Math.min(Math.max(r, 0), 1 - Number.EPSILON);
}

/**
 * Jittered exponential backoff ("equal jitter"): the exponential delay
 * `min(cap, base * 2^attempt)` is split in half; one half is fixed, the other
 * random, so retries spread out but never collapse to zero. A valid
 * `Retry-After` is honoured as a lower bound (clamped to `maxRetryAfterMs`).
 *
 * Never retried: `auth` (ask the owner to reauthorize), `permanent`,
 * `unsupported`, `ambiguous` (the provider may have applied it; e.g. an SMTP
 * timeout after DATA must not cause a duplicate send) and `tls` (never
 * downgrade). `invalid_cursor`, `conflict` and `not_found` reconcile instead
 * of repeating the operation.
 */
export function nextRetryDelay(
  input: RetryInput,
  policy: Partial<RetryPolicy> = {},
): RetryDecision {
  const p: RetryPolicy = { ...DEFAULT_RETRY_POLICY, ...policy };
  const stop = STOP[input.category];
  if (stop) return { action: 'stop', reason: stop };

  const attempt = Number.isInteger(input.attempt) && input.attempt > 0 ? input.attempt : 0;
  if (attempt >= p.maxAttempts) return { action: 'stop', reason: 'attempts_exhausted' };

  const exp = Math.min(p.capMs, p.baseMs * 2 ** Math.min(attempt, 52));
  const jittered = Math.round(exp / 2 + safeRandom(input.random) * (exp / 2));
  const retryAfter =
    typeof input.retryAfterMs === 'number' &&
    Number.isFinite(input.retryAfterMs) &&
    input.retryAfterMs > 0
      ? Math.min(input.retryAfterMs, p.maxRetryAfterMs)
      : 0;
  const delayMs = Math.max(jittered, Math.ceil(retryAfter));

  switch (input.category) {
    case 'invalid_cursor':
    case 'conflict':
    case 'not_found':
      return { action: 'reconcile', delayMs: attempt === 0 && retryAfter === 0 ? 0 : delayMs };
    case 'transient':
    case 'rate_limited':
    default:
      return { action: 'retry', delayMs };
  }
}
