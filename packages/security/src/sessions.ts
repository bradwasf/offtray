import type { SessionId } from '@shm/contracts';
import {
  type Clock,
  constantTimeEqual,
  hashToken,
  hmacSha512,
  isWellFormedToken,
  randomToken,
  systemClock,
} from './tokens';

export type SessionKind = 'desktop' | 'browser';

/** What a `SessionStore` persists. Never contains the token itself, only its SHA-384 hash. */
export interface SessionRecord {
  id: SessionId;
  /** base64url SHA-384 of the bearer token (see `hashToken`). */
  tokenHash: string;
  kind: SessionKind;
  deviceName: string;
  /** Epoch milliseconds. */
  createdAt: number;
  lastSeenAt: number;
  expiresAt: number;
}

/**
 * Persistence port for sessions. `@shm/storage` implements it structurally
 * (`store.sessions`); `MemorySessionStore` below is for tests and demo mode.
 * The interface is synchronous because the SQLite driver is synchronous.
 */
export interface SessionStore {
  insert(record: SessionRecord): void;
  findByTokenHash(tokenHash: string): SessionRecord | null;
  findById(id: SessionId): SessionRecord | null;
  /** Update last-seen time. */
  touch(id: SessionId, lastSeenAt: number): void;
  /** Returns true when a session was deleted. */
  delete(id: SessionId): boolean;
  /** Deletes every session except `exceptId` (if given). Returns the number deleted. */
  deleteAll(exceptId?: SessionId): number;
  list(): SessionRecord[];
  /** Deletes sessions whose absolute expiry is at or before `now`. Returns the number deleted. */
  deleteExpired(now: number): number;
}

export class MemorySessionStore implements SessionStore {
  readonly #byId = new Map<string, SessionRecord>();

  insert(record: SessionRecord): void {
    if (this.#byId.has(record.id)) throw new Error('duplicate session id');
    for (const r of this.#byId.values()) {
      if (r.tokenHash === record.tokenHash) throw new Error('duplicate token hash');
    }
    this.#byId.set(record.id, { ...record });
  }
  findByTokenHash(tokenHash: string): SessionRecord | null {
    for (const r of this.#byId.values()) if (r.tokenHash === tokenHash) return { ...r };
    return null;
  }
  findById(id: SessionId): SessionRecord | null {
    const r = this.#byId.get(id);
    return r ? { ...r } : null;
  }
  touch(id: SessionId, lastSeenAt: number): void {
    const r = this.#byId.get(id);
    if (r) r.lastSeenAt = lastSeenAt;
  }
  delete(id: SessionId): boolean {
    return this.#byId.delete(id);
  }
  deleteAll(exceptId?: SessionId): number {
    let n = 0;
    for (const id of [...this.#byId.keys()]) {
      if (id !== exceptId) {
        this.#byId.delete(id);
        n++;
      }
    }
    return n;
  }
  list(): SessionRecord[] {
    return [...this.#byId.values()].map((r) => ({ ...r }));
  }
  deleteExpired(now: number): number {
    let n = 0;
    for (const [id, r] of this.#byId) {
      if (r.expiresAt <= now) {
        this.#byId.delete(id);
        n++;
      }
    }
    return n;
  }
}

export interface SessionManagerOptions {
  store: SessionStore;
  /**
   * Server-held secret (at least 32 bytes) for deriving per-session CSRF
   * tokens. Keep it in the secret store so CSRF tokens survive restarts; a
   * per-launch value also works but invalidates CSRF tokens on restart.
   */
  csrfSecret: Uint8Array;
  /** Absolute lifetime. Default 30 days. */
  absoluteTtlMs?: number;
  /** Idle timeout measured from last-seen. Default 7 days. */
  idleTimeoutMs?: number;
  /** Minimum interval between last-seen writes for one session. Default 60 s. */
  touchIntervalMs?: number;
  clock?: Clock;
}

export interface CreatedSession {
  /** The bearer token for the cookie. Returned once; only its hash is stored. */
  token: string;
  session: SessionRecord;
  csrfToken: string;
}

export type SessionValidation =
  | { ok: true; session: SessionRecord }
  | { ok: false; reason: 'malformed' | 'unknown' | 'expired' | 'idle' };

const CSRF_LABEL = 'shm-csrf-v1';

/**
 * Opaque bearer-token sessions. Tokens are 256-bit random values; the store
 * only ever sees `hashToken(token)`. Validation enforces absolute expiry and
 * idle timeout and refreshes last-seen at most once per `touchIntervalMs`.
 */
export class SessionManager {
  readonly #store: SessionStore;
  readonly #csrfSecret: Buffer;
  readonly #absoluteTtlMs: number;
  readonly #idleTimeoutMs: number;
  readonly #touchIntervalMs: number;
  readonly #clock: Clock;

  constructor(options: SessionManagerOptions) {
    if (options.csrfSecret.byteLength < 32) {
      throw new RangeError('SessionManager: csrfSecret must be at least 32 bytes');
    }
    this.#store = options.store;
    this.#csrfSecret = Buffer.from(options.csrfSecret);
    this.#absoluteTtlMs = options.absoluteTtlMs ?? 30 * 24 * 3600_000;
    this.#idleTimeoutMs = options.idleTimeoutMs ?? 7 * 24 * 3600_000;
    this.#touchIntervalMs = options.touchIntervalMs ?? 60_000;
    this.#clock = options.clock ?? systemClock;
    if (this.#idleTimeoutMs <= 0 || this.#absoluteTtlMs <= 0 || this.#touchIntervalMs < 0) {
      throw new RangeError('SessionManager: invalid timing options');
    }
  }

  create(input: { kind: SessionKind; deviceName: string }): CreatedSession {
    const now = this.#clock();
    const token = randomToken(32);
    const session: SessionRecord = {
      id: randomToken(16) as SessionId,
      tokenHash: hashToken(token),
      kind: input.kind,
      deviceName: input.deviceName.slice(0, 64),
      createdAt: now,
      lastSeenAt: now,
      expiresAt: now + this.#absoluteTtlMs,
    };
    this.#store.insert(session);
    return { token, session, csrfToken: this.csrfTokenFor(session.id) };
  }

  /** Validate a presented bearer token. Expired or idle sessions are deleted on sight. */
  validate(token: unknown): SessionValidation {
    if (!isWellFormedToken(token, 128)) return { ok: false, reason: 'malformed' };
    const session = this.#store.findByTokenHash(hashToken(token));
    if (!session) return { ok: false, reason: 'unknown' };
    const now = this.#clock();
    if (now >= session.expiresAt) {
      this.#store.delete(session.id);
      return { ok: false, reason: 'expired' };
    }
    if (now - session.lastSeenAt >= this.#idleTimeoutMs) {
      this.#store.delete(session.id);
      return { ok: false, reason: 'idle' };
    }
    if (now - session.lastSeenAt >= this.#touchIntervalMs) {
      this.#store.touch(session.id, now);
      session.lastSeenAt = now;
    }
    return { ok: true, session };
  }

  /**
   * Issue a fresh token for an existing valid session and invalidate the old
   * one (session-fixation defence; call on any privilege change). The new
   * session gets a new id, so its CSRF token changes too.
   */
  rotate(token: unknown): CreatedSession | null {
    const v = this.validate(token);
    if (!v.ok) return null;
    this.#store.delete(v.session.id);
    return this.create({ kind: v.session.kind, deviceName: v.session.deviceName });
  }

  revoke(id: SessionId): boolean {
    return this.#store.delete(id);
  }

  /** Revoke every session, optionally keeping the caller's. */
  revokeAll(exceptId?: SessionId): number {
    return this.#store.deleteAll(exceptId);
  }

  /** Live sessions (expired and idle ones are pruned first). */
  list(): SessionRecord[] {
    const now = this.#clock();
    this.#store.deleteExpired(now);
    return this.#store
      .list()
      .filter((s) => now - s.lastSeenAt < this.#idleTimeoutMs)
      .sort((a, b) => a.createdAt - b.createdAt);
  }

  pruneExpired(): number {
    return this.#store.deleteExpired(this.#clock());
  }

  /** CSRF token for a session: HMAC-SHA-512(server secret, label, session id). Stateless. */
  csrfTokenFor(sessionId: SessionId): string {
    return hmacSha512(this.#csrfSecret, CSRF_LABEL, sessionId);
  }

  /** Constant-time verification of the `X-CSRF-Token` header against the session. */
  verifyCsrf(sessionId: SessionId, presented: unknown): boolean {
    if (typeof presented !== 'string' || presented.length === 0 || presented.length > 256) {
      return false;
    }
    return constantTimeEqual(this.csrfTokenFor(sessionId), presented);
  }
}
