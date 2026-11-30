import type Database from 'better-sqlite3-multiple-ciphers';
import type { Sqlite } from './db';

type Params = unknown[];

/**
 * Shared plumbing for repositories: cached prepared statements, the
 * transaction primitive and the set of conversations whose aggregates must be
 * recomputed before the outermost transaction commits.
 */
export class Ctx {
  readonly db: Sqlite;
  readonly now: () => number;
  readonly #statements = new Map<string, Database.Statement<Params>>();
  readonly #dirty = new Set<string>();
  #depth = 0;
  #flush: (conversationIds: string[]) => void = () => undefined;

  constructor(db: Sqlite, now: () => number) {
    this.db = db;
    this.now = now;
  }

  setFlushHandler(fn: (conversationIds: string[]) => void): void {
    this.#flush = fn;
  }

  stmt(sql: string): Database.Statement<Params> {
    let s = this.#statements.get(sql);
    if (!s) {
      s = this.db.prepare<Params>(sql);
      this.#statements.set(sql, s);
    }
    return s;
  }

  get<T>(sql: string, ...params: Params): T | undefined {
    return this.stmt(sql).get(...params) as T | undefined;
  }

  all<T>(sql: string, ...params: Params): T[] {
    return this.stmt(sql).all(...params) as T[];
  }

  run(sql: string, ...params: Params): Database.RunResult {
    return this.stmt(sql).run(...params);
  }

  /** Mark a conversation whose aggregates must be recomputed before commit. */
  markDirty(conversationId: string): void {
    this.#dirty.add(conversationId);
  }

  get inTransaction(): boolean {
    return this.#depth > 0;
  }

  /**
   * Run `fn` in a transaction. The outermost call uses BEGIN IMMEDIATE (so
   * concurrent writers on other connections serialize instead of failing on
   * lock upgrade) and recomputes dirty conversation aggregates before COMMIT.
   * Nested calls run in a SAVEPOINT. `fn` must be synchronous.
   */
  tx<T>(fn: () => T): T {
    if (this.#depth > 0) {
      this.#depth++;
      try {
        return this.db.transaction(fn)();
      } finally {
        this.#depth--;
      }
    }
    this.#depth++;
    try {
      return this.db
        .transaction(() => {
          const result = fn();
          // Recomputing may itself dirty nothing new, but loop defensively.
          for (let guard = 0; this.#dirty.size > 0 && guard < 5; guard++) {
            const ids = [...this.#dirty];
            this.#dirty.clear();
            this.#flush(ids);
          }
          return result;
        })
        .immediate();
    } finally {
      this.#depth--;
      this.#dirty.clear();
    }
  }
}
