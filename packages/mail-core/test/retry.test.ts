import { describe, expect, it } from 'vitest';
import type { ErrorCategory } from '@shm/contracts';
import { nextRetryDelay } from '../src';
import { mulberry32 } from './helpers/random';

const fixed = (v: number) => () => v;

describe('nextRetryDelay', () => {
  it('never retries auth, permanent, unsupported, ambiguous or tls', () => {
    const cases: Array<[ErrorCategory, string]> = [
      ['auth', 'needs_reauth'],
      ['permanent', 'permanent'],
      ['unsupported', 'unsupported'],
      ['ambiguous', 'ambiguous'],
      ['tls', 'tls'],
    ];
    for (const [category, reason] of cases) {
      expect(
        nextRetryDelay({ attempt: 0, category, retryAfterMs: 1_000, random: fixed(0.5) }),
      ).toEqual({ action: 'stop', reason });
    }
  });

  it('grows exponentially with equal jitter and is capped', () => {
    const at = (attempt: number, r: number) =>
      nextRetryDelay(
        { attempt, category: 'transient', random: fixed(r) },
        { baseMs: 1_000, capMs: 60_000, maxAttempts: 50 },
      );
    expect(at(0, 0)).toEqual({ action: 'retry', delayMs: 500 });
    expect(at(0, 0.999999)).toEqual({ action: 'retry', delayMs: 1_000 });
    expect(at(3, 0)).toEqual({ action: 'retry', delayMs: 4_000 });
    expect(at(3, 0.5)).toEqual({ action: 'retry', delayMs: 6_000 });
    expect(at(20, 0.5)).toEqual({ action: 'retry', delayMs: 45_000 });
    expect(at(40, 1)).toMatchObject({ delayMs: 60_000 });
  });

  it('honours Retry-After as a lower bound, clamped', () => {
    expect(
      nextRetryDelay({
        attempt: 0,
        category: 'rate_limited',
        retryAfterMs: 30_000,
        random: fixed(0.5),
      }),
    ).toEqual({ action: 'retry', delayMs: 30_000 });
    expect(
      nextRetryDelay({
        attempt: 0,
        category: 'transient',
        retryAfterMs: 10 * 86_400_000,
        random: fixed(0.5),
      }),
    ).toEqual({ action: 'retry', delayMs: 3_600_000 });
    for (const bad of [Number.NaN, -5, Number.POSITIVE_INFINITY, null]) {
      expect(
        nextRetryDelay({
          attempt: 0,
          category: 'rate_limited',
          retryAfterMs: bad,
          random: fixed(0),
        }),
      ).toEqual({ action: 'retry', delayMs: 500 });
    }
  });

  it('reconciles instead of repeating for cursor, conflict and not_found', () => {
    for (const category of ['invalid_cursor', 'conflict', 'not_found'] as const) {
      expect(nextRetryDelay({ attempt: 0, category, random: fixed(0.5) })).toEqual({
        action: 'reconcile',
        delayMs: 0,
      });
      expect(nextRetryDelay({ attempt: 2, category, random: fixed(0) })).toEqual({
        action: 'reconcile',
        delayMs: 2_000,
      });
    }
  });

  it('stops after maxAttempts', () => {
    expect(nextRetryDelay({ attempt: 12, category: 'transient', random: fixed(0.5) })).toEqual({
      action: 'stop',
      reason: 'attempts_exhausted',
    });
  });

  it('is deterministic for a seeded RNG and tolerates broken inputs', () => {
    const run = () => {
      const random = mulberry32(1234);
      return Array.from({ length: 8 }, (_, attempt) =>
        nextRetryDelay({ attempt, category: 'transient', random }),
      );
    };
    expect(run()).toEqual(run());
    expect(
      nextRetryDelay({ attempt: -3, category: 'transient', random: fixed(Number.NaN) }),
    ).toEqual({ action: 'retry', delayMs: 750 });
    expect(
      nextRetryDelay({
        attempt: 1.5,
        category: 'transient',
        random: () => {
          throw new Error('rng');
        },
      }),
    ).toEqual({ action: 'retry', delayMs: 750 });
  });
});
