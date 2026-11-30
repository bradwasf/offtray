import { DEFAULT_PREFERENCES, Preferences, type SessionId } from '@shm/contracts';
import type { Ctx } from '../context';
import { StorageValidationError } from '../errors';
import { parseJson } from '../util';

/* ================================================================== sessions */

/**
 * Structurally identical to `SessionRecord` in `@shm/security` (storage may not
 * depend on security; the server passes `store.sessions` as a `SessionStore`).
 */
export interface StoredSession {
  id: SessionId;
  tokenHash: string;
  kind: 'desktop' | 'browser';
  deviceName: string;
  createdAt: number;
  lastSeenAt: number;
  expiresAt: number;
}

interface SessionRow {
  id: string;
  token_hash: string;
  kind: 'desktop' | 'browser';
  device_name: string;
  created_at: number;
  last_seen_at: number;
  expires_at: number;
}

const toSession = (r: SessionRow): StoredSession => ({
  id: r.id as SessionId,
  tokenHash: r.token_hash,
  kind: r.kind,
  deviceName: r.device_name,
  createdAt: r.created_at,
  lastSeenAt: r.last_seen_at,
  expiresAt: r.expires_at,
});

/** Implements the `SessionStore` port of `@shm/security`. Stores token hashes only. */
export class SessionsRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  insert(record: StoredSession): void {
    if (!/^[A-Za-z0-9_-]{40,128}$/.test(record.tokenHash)) {
      throw new StorageValidationError('sessions store token hashes, not tokens');
    }
    this.#ctx.run(
      `INSERT INTO sessions (id, token_hash, kind, device_name, created_at, last_seen_at, expires_at)
       VALUES (?, ?, ?, ?, ?, ?, ?)`,
      record.id,
      record.tokenHash,
      record.kind,
      record.deviceName,
      record.createdAt,
      record.lastSeenAt,
      record.expiresAt,
    );
  }

  findByTokenHash(tokenHash: string): StoredSession | null {
    const r = this.#ctx.get<SessionRow>('SELECT * FROM sessions WHERE token_hash = ?', tokenHash);
    return r ? toSession(r) : null;
  }

  findById(id: SessionId): StoredSession | null {
    const r = this.#ctx.get<SessionRow>('SELECT * FROM sessions WHERE id = ?', id);
    return r ? toSession(r) : null;
  }

  touch(id: SessionId, lastSeenAt: number): void {
    this.#ctx.run('UPDATE sessions SET last_seen_at = ? WHERE id = ?', lastSeenAt, id);
  }

  delete(id: SessionId): boolean {
    return this.#ctx.run('DELETE FROM sessions WHERE id = ?', id).changes > 0;
  }

  deleteAll(exceptId?: SessionId): number {
    return this.#ctx.run('DELETE FROM sessions WHERE id IS NOT ?', exceptId ?? null).changes;
  }

  list(): StoredSession[] {
    return this.#ctx
      .all<SessionRow>('SELECT * FROM sessions ORDER BY created_at, id')
      .map(toSession);
  }

  deleteExpired(now: number): number {
    return this.#ctx.run('DELETE FROM sessions WHERE expires_at <= ?', now).changes;
  }
}

/* =============================================================== preferences */

/** Single-owner preferences, validated with the contracts schema on every read and write. */
export class PreferencesRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  get(): Preferences {
    const r = this.#ctx.get<{ json: string }>('SELECT json FROM preferences WHERE id = 1');
    const stored = parseJson<Record<string, unknown>>(r?.json, {});
    const merged = Preferences.safeParse({ ...DEFAULT_PREFERENCES, ...stored });
    return merged.success ? merged.data : { ...DEFAULT_PREFERENCES };
  }

  /** Shallow merge (matching `Preferences.partial()` in the API), validated as a whole. */
  patch(patch: Partial<Preferences>): Preferences {
    return this.#ctx.tx(() => {
      const defined = Object.fromEntries(Object.entries(patch).filter(([, v]) => v !== undefined));
      const next = Preferences.safeParse({ ...this.get(), ...defined });
      if (!next.success) throw new StorageValidationError('invalid preferences');
      this.#ctx.run(
        `INSERT INTO preferences (id, json, updated_at) VALUES (1, ?, ?)
         ON CONFLICT (id) DO UPDATE SET json = excluded.json, updated_at = excluded.updated_at`,
        JSON.stringify(next.data),
        this.#ctx.now(),
      );
      return next.data;
    });
  }
}

/* =========================================================== security events */

export interface SecurityEvent {
  seq: number;
  at: number;
  type: string;
  sessionId: string | null;
  accountId: string | null;
  detail: Record<string, string | number | boolean | null>;
}

/**
 * Append-only security event log. `detail` must hold only non-sensitive
 * metadata (reason codes, counts, opaque ids); values are limited to scalars
 * and short strings.
 */
export class SecurityEventsRepo {
  readonly #ctx: Ctx;

  constructor(ctx: Ctx) {
    this.#ctx = ctx;
  }

  append(
    type: string,
    options: {
      sessionId?: string | null;
      accountId?: string | null;
      detail?: Record<string, string | number | boolean | null>;
    } = {},
  ): void {
    if (!/^[a-z][a-z0-9_]{0,63}$/.test(type))
      throw new StorageValidationError('invalid event type');
    const detail: Record<string, string | number | boolean | null> = {};
    for (const [k, v] of Object.entries(options.detail ?? {}).slice(0, 20)) {
      detail[k.slice(0, 64)] = typeof v === 'string' ? v.slice(0, 200) : v;
    }
    this.#ctx.run(
      'INSERT INTO security_events (at, type, session_id, account_id, detail_json) VALUES (?, ?, ?, ?, ?)',
      this.#ctx.now(),
      type,
      options.sessionId ?? null,
      options.accountId ?? null,
      JSON.stringify(detail),
    );
  }

  list(options: { limit?: number; beforeSeq?: number } = {}): SecurityEvent[] {
    const limit = Math.min(Math.max(options.limit ?? 100, 1), 1000);
    return this.#ctx
      .all<{
        seq: number;
        at: number;
        type: string;
        session_id: string | null;
        account_id: string | null;
        detail_json: string;
      }>(
        `SELECT * FROM security_events WHERE seq < ? ORDER BY seq DESC LIMIT ?`,
        options.beforeSeq ?? Number.MAX_SAFE_INTEGER,
        limit,
      )
      .map((r) => ({
        seq: r.seq,
        at: r.at,
        type: r.type,
        sessionId: r.session_id,
        accountId: r.account_id,
        detail: parseJson(r.detail_json, {}),
      }));
  }

  prune(olderThan: number): number {
    return this.#ctx.run('DELETE FROM security_events WHERE at < ?', olderThan).changes;
  }
}
