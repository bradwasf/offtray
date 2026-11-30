import { join } from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  type Migration,
  MigrationError,
  MIGRATIONS,
  SCHEMA_VERSION,
  SchemaTooNewError,
  Store,
} from '../src';
import { labelsAccount, msg, newKey, tempDir } from './helpers';

/** A synthetic future migration, used only to exercise the forward path. */
const V2_TEST: Migration = {
  version: 2,
  name: 'test: add accounts.nickname',
  up(db) {
    db.exec(`ALTER TABLE accounts ADD COLUMN nickname TEXT NOT NULL DEFAULT ''`);
    db.exec(`UPDATE accounts SET nickname = 'n:' || display_name`);
  },
};

describe('migrations', () => {
  it('migration 1 is the initial schema and head equals the migration count', () => {
    expect(MIGRATIONS[0]?.version).toBe(1);
    expect(SCHEMA_VERSION).toBe(MIGRATIONS.length);
  });

  it('migrates a synthetic v1 database with data to head, preserving the data', () => {
    const dataDir = join(tempDir(), 'd');
    const key = newKey();
    const v1 = Store.open({ dataDir, key });
    expect(v1.info().schemaVersion).toBe(1);
    const acct = labelsAccount(v1, 'legacy');
    const r = v1.messages.upsert(acct, msg({ h: { subject: 'kept across migration' } }));
    v1.close();

    const v2 = Store.open({ dataDir, key, migrations: [...MIGRATIONS, V2_TEST] });
    expect(v2.migration).toEqual({ from: 1, to: 2, applied: [2] });
    expect(v2.messages.get(r.messageId)?.subject).toBe('kept across migration');
    v2.close();

    // Re-opening at head applies nothing.
    const again = Store.open({ dataDir, key, migrations: [...MIGRATIONS, V2_TEST] });
    expect(again.migration.applied).toEqual([]);
    again.close();
  });

  it('refuses a database newer than the code', () => {
    const dataDir = join(tempDir(), 'd');
    const key = newKey();
    Store.open({ dataDir, key, migrations: [...MIGRATIONS, V2_TEST] }).close();
    expect(() => Store.open({ dataDir, key })).toThrow(SchemaTooNewError);
  });

  it('a failing migration is rolled back completely and the version is unchanged', () => {
    const dataDir = join(tempDir(), 'd');
    const key = newKey();
    Store.open({ dataDir, key }).close();
    const broken: Migration = {
      version: 2,
      name: 'test: broken',
      up(db) {
        db.exec('CREATE TABLE half_done (x INTEGER)');
        db.exec('THIS IS NOT SQL');
      },
    };
    expect(() => Store.open({ dataDir, key, migrations: [...MIGRATIONS, broken] })).toThrow(
      MigrationError,
    );
    const s = Store.open({ dataDir, key });
    expect(s.info().schemaVersion).toBe(1);
    s.close();
  });
});
