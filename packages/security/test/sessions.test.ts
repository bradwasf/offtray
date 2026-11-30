import { describe, expect, it } from 'vitest';
import type { SessionId } from '@shm/contracts';
import {
  BootstrapSecret,
  constantTimeEqual,
  hashToken,
  MemorySessionStore,
  randomToken,
  SessionManager,
  TokenBucketLimiter,
} from '../src';

const HOUR = 3600_000;
const DAY = 24 * HOUR;

function setup(opts: { touchIntervalMs?: number } = {}) {
  let now = Date.UTC(2026, 0, 1);
  const clock = () => now;
  const store = new MemorySessionStore();
  const manager = new SessionManager({
    store,
    csrfSecret: Buffer.alloc(32, 7),
    absoluteTtlMs: 30 * DAY,
    idleTimeoutMs: 7 * DAY,
    touchIntervalMs: opts.touchIntervalMs ?? 60_000,
    clock,
  });
  return {
    store,
    manager,
    advance: (ms: number) => {
      now += ms;
    },
  };
}

describe('tokens', () => {
  it('randomToken is base64url with 256 bits by default and unique', () => {
    const a = randomToken();
    expect(a).toMatch(/^[A-Za-z0-9_-]{43}$/);
    expect(new Set(Array.from({ length: 200 }, () => randomToken())).size).toBe(200);
    expect(() => randomToken(8)).toThrow();
  });

  it('constantTimeEqual compares exactly', () => {
    expect(constantTimeEqual('abc', 'abc')).toBe(true);
    expect(constantTimeEqual('abc', 'abd')).toBe(false);
    expect(constantTimeEqual('abc', 'abcd')).toBe(false);
    expect(constantTimeEqual('', '')).toBe(true);
  });

  it('hashToken is SHA-384 base64url and does not contain the token', () => {
    const t = randomToken();
    const h = hashToken(t);
    expect(h).toHaveLength(64);
    expect(h).not.toContain(t);
    expect(hashToken(t)).toBe(h);
  });
});

describe('SessionManager', () => {
  it('stores only the token hash', () => {
    const { manager, store } = setup();
    const { token, session } = manager.create({ kind: 'desktop', deviceName: 'Test Mac' });
    const stored = store.list();
    expect(stored).toHaveLength(1);
    expect(JSON.stringify(stored)).not.toContain(token);
    expect(stored[0]?.tokenHash).toBe(hashToken(token));
    expect(session.id).toMatch(/^[A-Za-z0-9_-]+$/);
  });

  it('validates, then rejects after absolute expiry', () => {
    const { manager, advance } = setup({ touchIntervalMs: 0 });
    const { token } = manager.create({ kind: 'browser', deviceName: 'b' });
    expect(manager.validate(token).ok).toBe(true);
    for (let i = 0; i < 7; i++) {
      advance(4 * DAY); // keep it from going idle
      expect(manager.validate(token).ok).toBe(true);
    }
    advance(2 * DAY - 1); // just under 30 days
    expect(manager.validate(token).ok).toBe(true);
    advance(1); // exactly 30 days
    expect(manager.validate(token)).toEqual({ ok: false, reason: 'expired' });
    expect(manager.validate(token)).toEqual({ ok: false, reason: 'unknown' });
  });

  it('expires idle sessions', () => {
    const { manager, advance } = setup();
    const { token } = manager.create({ kind: 'browser', deviceName: 'b' });
    advance(7 * DAY - 1);
    expect(manager.validate(token).ok).toBe(true);
    advance(7 * DAY);
    expect(manager.validate(token)).toEqual({ ok: false, reason: 'idle' });
  });

  it('throttles last-seen writes', () => {
    const { manager, store, advance } = setup({ touchIntervalMs: 60_000 });
    const { token, session } = manager.create({ kind: 'browser', deviceName: 'b' });
    let touches = 0;
    const orig = store.touch.bind(store);
    store.touch = (id, at) => {
      touches++;
      orig(id, at);
    };
    for (let i = 0; i < 10; i++) {
      advance(1000);
      manager.validate(token);
    }
    expect(touches).toBe(0);
    advance(60_000);
    manager.validate(token);
    expect(touches).toBe(1);
    expect(store.findById(session.id)?.lastSeenAt).toBe(session.createdAt + 70_000);
  });

  it('rejects malformed and unknown tokens', () => {
    const { manager } = setup();
    expect(manager.validate(undefined).ok).toBe(false);
    expect(manager.validate('short')).toEqual({ ok: false, reason: 'malformed' });
    expect(manager.validate('a'.repeat(5000))).toEqual({ ok: false, reason: 'malformed' });
    expect(manager.validate("x'; DROP TABLE sessions;--")).toEqual({
      ok: false,
      reason: 'malformed',
    });
    expect(manager.validate(randomToken())).toEqual({ ok: false, reason: 'unknown' });
  });

  it('rotation invalidates the old token (fixation defence) and changes the CSRF token', () => {
    const { manager } = setup();
    const first = manager.create({ kind: 'desktop', deviceName: 'd' });
    const rotated = manager.rotate(first.token);
    expect(rotated).not.toBeNull();
    expect(rotated?.token).not.toBe(first.token);
    expect(rotated?.session.id).not.toBe(first.session.id);
    expect(rotated?.csrfToken).not.toBe(first.csrfToken);
    expect(manager.validate(first.token).ok).toBe(false);
    expect(manager.validate(rotated?.token).ok).toBe(true);
    expect(manager.rotate(first.token)).toBeNull();
  });

  it('revokes one, revokes all except the caller, lists live sessions', () => {
    const { manager } = setup();
    const a = manager.create({ kind: 'desktop', deviceName: 'a' });
    const b = manager.create({ kind: 'browser', deviceName: 'b' });
    const c = manager.create({ kind: 'browser', deviceName: 'c' });
    expect(manager.list().map((s) => s.deviceName)).toEqual(['a', 'b', 'c']);
    expect(manager.revoke(b.session.id)).toBe(true);
    expect(manager.validate(b.token).ok).toBe(false);
    expect(manager.revokeAll(a.session.id)).toBe(1);
    expect(manager.validate(c.token).ok).toBe(false);
    expect(manager.validate(a.token).ok).toBe(true);
    expect(manager.revokeAll()).toBe(1);
    expect(manager.validate(a.token).ok).toBe(false);
  });

  it('CSRF tokens are per session and verified exactly', () => {
    const { manager } = setup();
    const a = manager.create({ kind: 'desktop', deviceName: 'a' });
    const b = manager.create({ kind: 'desktop', deviceName: 'b' });
    expect(a.csrfToken).not.toBe(b.csrfToken);
    expect(manager.verifyCsrf(a.session.id, a.csrfToken)).toBe(true);
    expect(manager.verifyCsrf(a.session.id, b.csrfToken)).toBe(false);
    expect(manager.verifyCsrf(a.session.id, a.csrfToken.slice(1))).toBe(false);
    expect(manager.verifyCsrf(a.session.id, undefined)).toBe(false);
    expect(manager.verifyCsrf(a.session.id, '')).toBe(false);
    const other = new SessionManager({
      store: new MemorySessionStore(),
      csrfSecret: Buffer.alloc(32, 8),
    });
    expect(other.verifyCsrf(a.session.id, a.csrfToken)).toBe(false);
  });

  it('refuses a short CSRF secret', () => {
    expect(
      () => new SessionManager({ store: new MemorySessionStore(), csrfSecret: Buffer.alloc(16) }),
    ).toThrow();
  });

  it('prunes expired sessions', () => {
    const { manager, advance } = setup();
    manager.create({ kind: 'desktop', deviceName: 'a' });
    advance(31 * DAY);
    expect(manager.pruneExpired()).toBe(1);
    expect(manager.list()).toEqual([]);
    expect(manager.revoke('nope' as SessionId)).toBe(false);
  });
});

describe('BootstrapSecret', () => {
  const secret = randomToken(32);

  it('accepts the right secret once, then refuses replay', () => {
    const b = new BootstrapSecret(secret);
    expect(b.verify(secret)).toBe('ok');
    expect(b.state).toBe('consumed');
    expect(b.verify(secret)).toBe('consumed');
    expect(b.verify('anything')).toBe('consumed');
  });

  it('locks after N failures, even for the right secret afterwards', () => {
    const b = new BootstrapSecret(secret, { maxFailures: 3 });
    expect(b.verify('wrong-1')).toBe('invalid');
    expect(b.verify(secret.slice(0, -1))).toBe('invalid');
    expect(b.verify(undefined)).toBe('locked');
    expect(b.state).toBe('locked');
    expect(b.verify(secret)).toBe('locked');
  });

  it('allows success after fewer than N failures', () => {
    const b = new BootstrapSecret(secret, { maxFailures: 3 });
    expect(b.verify('x'.repeat(5000))).toBe('invalid');
    expect(b.verify(secret)).toBe('ok');
    expect(b.failures).toBe(1);
  });

  it('refuses a weak secret', () => {
    expect(() => new BootstrapSecret('short')).toThrow();
  });
});

describe('TokenBucketLimiter', () => {
  it('limits bursts and refills over time', () => {
    let now = 0;
    const rl = new TokenBucketLimiter({ capacity: 3, refillPerSecond: 1, clock: () => now });
    expect(rl.take('k').allowed).toBe(true);
    expect(rl.take('k').allowed).toBe(true);
    expect(rl.take('k').allowed).toBe(true);
    const denied = rl.take('k');
    expect(denied.allowed).toBe(false);
    expect(denied.retryAfterMs).toBe(1000);
    expect(rl.take('other').allowed).toBe(true);
    now += 1000;
    expect(rl.take('k').allowed).toBe(true);
    expect(rl.take('k').allowed).toBe(false);
    now += 100_000;
    expect(rl.take('k').remaining).toBe(2);
  });

  it('bounds memory with LRU eviction', () => {
    let now = 0;
    const rl = new TokenBucketLimiter({
      capacity: 1,
      refillPerSecond: 0.001,
      maxKeys: 100,
      clock: () => now,
    });
    for (let i = 0; i < 10_000; i++) rl.take(`key-${i}`);
    expect(rl.size).toBe(100);
    // A hot key that keeps being used is not evicted by a flood of new keys.
    const rl2 = new TokenBucketLimiter({
      capacity: 1,
      refillPerSecond: 0.001,
      maxKeys: 10,
      clock: () => now,
    });
    rl2.take('hot');
    for (let i = 0; i < 100; i++) {
      now++;
      expect(rl2.take('hot').allowed).toBe(false);
      rl2.take(`flood-${i}`);
    }
  });
});
