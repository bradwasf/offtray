import type { Sqlite } from './db';
import { MigrationError, SchemaTooNewError } from './errors';
import { MIGRATION_1_BLOBS, MIGRATION_1_MAIN } from './schema';

export interface Migration {
  version: number;
  name: string;
  /**
   * Runs inside one IMMEDIATE transaction together with the version bump.
   * Blob-database DDL must be idempotent (`IF NOT EXISTS`): the two files
   * commit separately in WAL mode, so a crash may require re-running it.
   */
  up(db: Sqlite): void;
}

/** Forward-only, numbered migrations. Never edit a released migration: add a new one. */
export const MIGRATIONS: readonly Migration[] = [
  {
    version: 1,
    name: 'initial schema',
    up(db) {
      db.exec(MIGRATION_1_BLOBS);
      db.exec(MIGRATION_1_MAIN);
    },
  },
];

export const SCHEMA_VERSION = MIGRATIONS.length;

const CREATE_TABLE = `CREATE TABLE IF NOT EXISTS main.schema_version (
  version INTEGER PRIMARY KEY,
  name TEXT NOT NULL,
  applied_at INTEGER NOT NULL
) STRICT`;

export function currentSchemaVersion(db: Sqlite): number {
  db.exec(CREATE_TABLE);
  const row = db.prepare('SELECT max(version) AS v FROM main.schema_version').get() as {
    v: number | null;
  };
  return row.v ?? 0;
}

export interface MigrationResult {
  from: number;
  to: number;
  applied: number[];
}

/**
 * Apply pending migrations. Preflight refuses a database whose schema is newer
 * than `migrations` (a downgrade). Each migration runs in its own transaction
 * and is recorded in `schema_version`; a failure rolls it back completely.
 */
export function migrate(
  db: Sqlite,
  options: { migrations?: readonly Migration[]; upTo?: number; now?: () => number } = {},
): MigrationResult {
  const migrations = options.migrations ?? MIGRATIONS;
  migrations.forEach((m, i) => {
    if (m.version !== i + 1) throw new Error('migrations must be numbered 1..n without gaps');
  });
  const head = migrations.length;
  const target = Math.min(options.upTo ?? head, head);
  const from = currentSchemaVersion(db);
  if (from > head) throw new SchemaTooNewError(from, head);
  const now = options.now ?? Date.now;
  const applied: number[] = [];
  for (const m of migrations) {
    if (m.version <= from || m.version > target) continue;
    try {
      db.transaction(() => {
        m.up(db);
        db.prepare(
          'INSERT INTO main.schema_version (version, name, applied_at) VALUES (?, ?, ?)',
        ).run(m.version, m.name, now());
        // user_version mirrors schema_version for external tooling. Integer from code, not input.
        db.pragma(`main.user_version = ${Math.trunc(m.version)}`);
      }).immediate();
    } catch (e) {
      throw new MigrationError(m.version, { cause: e });
    }
    applied.push(m.version);
  }
  return { from, to: currentSchemaVersion(db), applied };
}
