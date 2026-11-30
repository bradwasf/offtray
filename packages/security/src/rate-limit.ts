import { type Clock, systemClock } from './tokens';

export interface RateLimiterOptions {
  /** Maximum burst (bucket size). */
  capacity: number;
  /** Tokens added per second. */
  refillPerSecond: number;
  /** Upper bound on tracked keys; the least recently used key is evicted beyond it. Default 10 000. */
  maxKeys?: number;
  clock?: Clock;
}

export interface RateLimitResult {
  allowed: boolean;
  /** Tokens left after this call. */
  remaining: number;
  /** When not allowed: milliseconds until the request would be allowed. 0 otherwise. */
  retryAfterMs: number;
}

interface Bucket {
  tokens: number;
  updatedAt: number;
}

/**
 * In-memory token bucket keyed by string (client address, session id, route).
 * Memory is bounded by `maxKeys` with LRU eviction; an evicted key simply
 * starts again with a full bucket, so eviction can only loosen limits for keys
 * idle long enough to be least-recently used.
 */
export class TokenBucketLimiter {
  readonly #buckets = new Map<string, Bucket>();
  readonly #capacity: number;
  readonly #ratePerMs: number;
  readonly #maxKeys: number;
  readonly #clock: Clock;

  constructor(options: RateLimiterOptions) {
    if (!(options.capacity >= 1) || !(options.refillPerSecond > 0)) {
      throw new RangeError('rate limiter: capacity >= 1 and refillPerSecond > 0 required');
    }
    this.#capacity = options.capacity;
    this.#ratePerMs = options.refillPerSecond / 1000;
    this.#maxKeys = options.maxKeys ?? 10_000;
    if (!Number.isInteger(this.#maxKeys) || this.#maxKeys < 1) {
      throw new RangeError('rate limiter: maxKeys must be a positive integer');
    }
    this.#clock = options.clock ?? systemClock;
  }

  get size(): number {
    return this.#buckets.size;
  }

  take(key: string, cost = 1): RateLimitResult {
    if (!(cost > 0) || cost > this.#capacity) throw new RangeError('rate limiter: invalid cost');
    const now = this.#clock();
    let bucket = this.#buckets.get(key);
    if (bucket) {
      this.#buckets.delete(key); // re-insert below to mark as most recently used
      const elapsed = Math.max(0, now - bucket.updatedAt);
      bucket.tokens = Math.min(this.#capacity, bucket.tokens + elapsed * this.#ratePerMs);
      bucket.updatedAt = now;
    } else {
      bucket = { tokens: this.#capacity, updatedAt: now };
      while (this.#buckets.size >= this.#maxKeys) {
        const oldest = this.#buckets.keys().next();
        if (oldest.done) break;
        this.#buckets.delete(oldest.value);
      }
    }
    this.#buckets.set(key, bucket);
    if (bucket.tokens >= cost) {
      bucket.tokens -= cost;
      return { allowed: true, remaining: Math.floor(bucket.tokens), retryAfterMs: 0 };
    }
    const deficit = cost - bucket.tokens;
    return {
      allowed: false,
      remaining: Math.floor(bucket.tokens),
      retryAfterMs: Math.ceil(deficit / this.#ratePerMs),
    };
  }

  reset(key: string): void {
    this.#buckets.delete(key);
  }
}
