import { readFile } from 'node:fs/promises';
import { describe, expect, it } from 'vitest';
import { routes } from '../src';
import {
  checkExamples,
  componentTable,
  EXAMPLES_PATH,
  OPENAPI_PATH,
  renderFiles,
} from '../scripts/export-openapi';
import { examples } from '../scripts/examples';

interface Operation {
  operationId: string;
  'x-auth': string;
}

describe('openapi export', () => {
  it('committed openapi.json and examples.json are up to date', async () => {
    const files = await renderFiles();
    for (const file of [OPENAPI_PATH, EXAMPLES_PATH]) {
      const committed = await readFile(file, 'utf8');
      expect(committed, `${file} is stale: run \`pnpm --filter @offtray/contracts openapi\``).toBe(
        files[file],
      );
    }
  });

  it('every example parses with its schema, and coverage is complete', () => {
    expect(checkExamples()).toEqual([]);
    const table = componentTable();
    for (const [name, group] of Object.entries(examples)) {
      const schema = table.byName.get(name);
      expect(schema, name).toBeDefined();
      for (const entry of group.entries) {
        expect(schema?.safeParse(entry.value).success, `${name}/${entry.name}`).toBe(true);
        if (entry.canonical !== undefined) {
          expect(schema?.safeParse(entry.canonical).success, `${name}/${entry.name}`).toBe(true);
        }
      }
    }
  });

  it('has one operation per route with its auth and path', async () => {
    const doc = JSON.parse(await readFile(OPENAPI_PATH, 'utf8')) as {
      paths: Record<string, Record<string, Operation>>;
    };
    const ops = new Map<string, { method: string; path: string; auth: string }>();
    for (const [path, item] of Object.entries(doc.paths)) {
      for (const [method, op] of Object.entries(item)) {
        ops.set(op.operationId, { method: method.toUpperCase(), path, auth: op['x-auth'] });
      }
    }
    expect([...ops.keys()].sort()).toEqual(Object.keys(routes).sort());
    for (const [name, def] of Object.entries(routes)) {
      expect(ops.get(name)).toEqual({
        method: def.method,
        path: def.path.replace(/:([A-Za-z0-9_]+)/g, '{$1}'),
        auth: def.auth,
      });
    }
  });

  it('emits every exported schema as a component under its own name', async () => {
    const doc = JSON.parse(await readFile(OPENAPI_PATH, 'utf8')) as {
      components: { schemas: Record<string, unknown> };
    };
    const names = Object.keys(doc.components.schemas);
    for (const name of ['Account', 'ServerEvent', 'CreateAccountRequest', 'Instant', 'ApiError']) {
      expect(names).toContain(name);
    }
    expect(names.sort()).toEqual([...componentTable().byName.keys()].sort());
  });
});
