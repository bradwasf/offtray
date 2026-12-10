/**
 * Exports the HTTP contract as an OpenAPI 3.1 document (`openapi.json`) and
 * the golden example values (`examples.json`) that the Rust mirror in
 * `crates/offtray-contracts` must round-trip.
 *
 *   pnpm --filter @offtray/contracts openapi         # write both files
 *   pnpm --filter @offtray/contracts openapi:check   # fail if either is stale
 *
 * Rules of the generated document:
 * - Every exported Zod schema of `src/` (except the desktop IPC messages,
 *   which are not HTTP) is emitted once under `components.schemas` with its
 *   export name, and referenced by `$ref` wherever it is used.
 * - Route schemas that `api.ts` declares inline get a synthesized component
 *   name: `<RouteName><Body|Query|Response>` in PascalCase, e.g.
 *   `ListPasskeysResponse`. They are listed in `x-synthesized-schemas`.
 * - Schemas are the Zod *input* form (what a client sends: defaults optional,
 *   query booleans as the strings "true"/"false"), produced by
 *   `z.toJSONSchema(..., { io: 'input' })`. Every object schema with declared
 *   properties additionally gets `additionalProperties: false`, because the
 *   server rejects unknown fields (Zod itself would strip them).
 * - Operations carry `operationId` (the route name), `x-auth` (the route's
 *   `auth`), path parameters (`:id` becomes `{id}`), query parameters (each
 *   referencing its property of the query component), the JSON body and the
 *   JSON response; routes without a response schema answer 204 unless listed
 *   in NON_JSON_RESPONSES below. Error responses are `ApiError`.
 * - Output is deterministic: keys are sorted recursively and the files are
 *   formatted with the repository's Prettier configuration.
 */
import { readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { isDeepStrictEqual } from 'node:util';
import { fileURLToPath, pathToFileURL } from 'node:url';
import * as prettier from 'prettier';
import { z } from 'zod';
import * as aiModule from '../src/ai';
import * as apiModule from '../src/api';
import { API_PREFIX, CSRF_HEADER, routes, SESSION_COOKIE, type RouteDef } from '../src/api';
import * as capabilitiesModule from '../src/capabilities';
import * as domainModule from '../src/domain';
import * as errorsModule from '../src/errors';
import * as eventsModule from '../src/events';
import * as foldersModule from '../src/folders';
import * as microsoftModule from '../src/microsoft';
import * as idsModule from '../src/ids';
import * as pushModule from '../src/push';
import { examples, type ExampleEntry } from './examples';

export const PACKAGE_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
export const OPENAPI_PATH = path.join(PACKAGE_DIR, 'openapi.json');
export const EXAMPLES_PATH = path.join(PACKAGE_DIR, 'examples.json');

type Json = null | boolean | number | string | Json[] | { [key: string]: Json };
type JsonObject = { [key: string]: Json };

/** Source modules whose exported Zod schemas form the HTTP contract, in a fixed order. */
const SOURCE_MODULES: Record<string, Record<string, unknown>> = {
  ids: idsModule,
  errors: errorsModule,
  capabilities: capabilitiesModule,
  domain: domainModule,
  api: apiModule,
  events: eventsModule,
  ai: aiModule,
  folders: foldersModule,
  push: pushModule,
  microsoft: microsoftModule,
};

/** Routes whose response is not JSON. Everything else without a response schema is 204. */
const NON_JSON_RESPONSES: Record<string, { contentType: string; description: string }> = {
  getAttachment: {
    contentType: 'application/octet-stream',
    description:
      'The attachment bytes. The actual Content-Type is the attachment type; always ' +
      '`Content-Disposition: attachment` and `X-Content-Type-Options: nosniff` unless ' +
      '`inline=true` and the type is inert.',
  },
  getMessageSource: {
    contentType: 'application/octet-stream',
    description:
      'The original message source as a download: `application/octet-stream`, ' +
      '`Content-Disposition: attachment`, `X-Content-Type-Options: nosniff`.',
  },
  oauthCallback: {
    contentType: 'text/html',
    description: 'A small static HTML page. Reveals nothing without a valid pending `state`.',
  },
  events: {
    contentType: 'text/event-stream',
    description:
      'Server-sent events; each `data` field is one `ServerEvent` (see `x-event-schema`).',
  },
};

/** Routes whose request body is raw bytes rather than JSON. */
const RAW_BODIES: Record<string, { description: string }> = {
  addDraftAttachment: {
    description:
      'Raw upload. The body is the file bytes; filename and type come from the `X-Filename` ' +
      '(URI-encoded) and `Content-Type` headers.',
  },
};

type RoutePart = 'body' | 'query' | 'response';
const PART_SUFFIX: Record<RoutePart, string> = {
  body: 'Body',
  query: 'Query',
  response: 'Response',
};

export interface ComponentTable {
  /** Component name to schema, sorted by name. */
  byName: Map<string, z.ZodType>;
  /** Schema instance to component name. */
  nameOf: Map<z.ZodType, string>;
  /** Names synthesized for inline route schemas. */
  synthesized: Set<string>;
}

const pascal = (name: string) => name.charAt(0).toUpperCase() + name.slice(1);

/** Every exported Zod schema plus the synthesized names of inline route schemas. */
export function componentTable(): ComponentTable {
  const found: Array<[string, z.ZodType]> = [];
  for (const mod of Object.values(SOURCE_MODULES)) {
    for (const [name, value] of Object.entries(mod)) {
      if (value instanceof z.ZodType) found.push([name, value]);
    }
  }
  const nameOf = new Map<z.ZodType, string>();
  const byName = new Map<string, z.ZodType>();
  for (const [name, schema] of found) {
    const other = nameOf.get(schema);
    if (other !== undefined) throw new Error(`schema exported twice: ${other} and ${name}`);
    if (byName.has(name)) throw new Error(`duplicate export name ${name}`);
    nameOf.set(schema, name);
    byName.set(name, schema);
  }
  const synthesized = new Set<string>();
  for (const [routeName, def] of Object.entries(routes) as Array<[string, RouteDef]>) {
    for (const part of ['body', 'query', 'response'] as const) {
      const schema = def[part];
      if (schema === undefined || nameOf.has(schema)) continue;
      const name = `${pascal(routeName)}${PART_SUFFIX[part]}`;
      if (byName.has(name)) throw new Error(`synthesized name ${name} collides with an export`);
      nameOf.set(schema, name);
      byName.set(name, schema);
      synthesized.add(name);
    }
  }
  const sorted = new Map([...byName.entries()].sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
  return { byName: sorted, nameOf, synthesized };
}

const ref = (name: string): JsonObject => ({ $ref: `#/components/schemas/${name}` });

/** Recursively sorts object keys; array order is kept. */
export function sortKeys(value: Json): Json {
  if (Array.isArray(value)) return value.map(sortKeys);
  if (value !== null && typeof value === 'object') {
    const out: JsonObject = {};
    for (const key of Object.keys(value).sort()) out[key] = sortKeys(value[key] as Json);
    return out;
  }
  return value;
}

/** Adds `additionalProperties: false` to every object schema with declared properties. */
function closeObjects(value: Json): Json {
  if (Array.isArray(value)) return value.map(closeObjects);
  if (value === null || typeof value !== 'object') return value;
  const out: JsonObject = {};
  for (const [k, v] of Object.entries(value)) {
    // `properties` maps names to schemas, so recurse into each schema, not the map.
    if (k === 'properties' && v !== null && typeof v === 'object' && !Array.isArray(v)) {
      out[k] = Object.fromEntries(Object.entries(v).map(([p, s]) => [p, closeObjects(s)]));
    } else {
      out[k] = closeObjects(v);
    }
  }
  if (
    out.type === 'object' &&
    out.properties !== undefined &&
    out.additionalProperties === undefined
  ) {
    out.additionalProperties = false;
  }
  return out;
}

function componentSchemas(table: ComponentTable): JsonObject {
  const registry = z.registry<{ id: string }>();
  for (const [name, schema] of table.byName) registry.add(schema, { id: name });
  const generated = z.toJSONSchema(registry, {
    io: 'input',
    target: 'draft-2020-12',
    unrepresentable: 'throw',
    uri: (id) => `#/components/schemas/${id}`,
  }) as unknown as { schemas: Record<string, JsonObject> };
  const out: JsonObject = {};
  for (const name of table.byName.keys()) {
    const schema = generated.schemas[name];
    if (schema === undefined) throw new Error(`zod emitted no schema for ${name}`);
    const { $schema: _schema, $id: _id, ...rest } = schema;
    out[name] = closeObjects(rest);
  }
  return out;
}

/** JSON Schema of one path parameter: a reference when the schema is a component. */
function parameterSchema(schema: z.ZodType, table: ComponentTable): JsonObject {
  const name = table.nameOf.get(schema);
  if (name !== undefined) return ref(name);
  const { $schema: _schema, ...rest } = z.toJSONSchema(schema, { io: 'input' }) as JsonObject;
  return rest;
}

function objectShape(schema: z.ZodType, what: string): Record<string, z.ZodType> {
  if (!(schema instanceof z.ZodObject)) throw new Error(`${what} must be a z.object`);
  return schema.shape;
}

function operation(
  routeName: string,
  def: RouteDef,
  table: ComponentTable,
  components: JsonObject,
): JsonObject {
  const parameters: Json[] = [];
  if (def.params !== undefined) {
    for (const [name, schema] of Object.entries(objectShape(def.params, `${routeName}.params`))) {
      parameters.push({ in: 'path', name, required: true, schema: parameterSchema(schema, table) });
    }
  }
  if (def.query !== undefined) {
    const queryName = table.nameOf.get(def.query);
    if (queryName === undefined) throw new Error(`${routeName}.query has no component`);
    const component = components[queryName] as JsonObject;
    const required = new Set((component.required as string[] | undefined) ?? []);
    for (const name of Object.keys(objectShape(def.query, `${routeName}.query`))) {
      parameters.push({
        in: 'query',
        name,
        required: required.has(name),
        schema: { $ref: `#/components/schemas/${queryName}/properties/${name}` },
      });
    }
  }
  const op: JsonObject = {
    operationId: routeName,
    'x-auth': def.auth,
    responses: {
      default: {
        description: 'Error. The HTTP status follows `error.code`.',
        content: { 'application/json': { schema: ref('ApiError') } },
      },
    },
  };
  if (def.auth === 'session') {
    op.security = def.method === 'GET' ? [{ session: [] }] : [{ session: [], csrf: [] }];
  } else {
    op.security = [];
  }
  if (def.query !== undefined) op['x-query-schema'] = ref(table.nameOf.get(def.query) ?? '');
  const raw = RAW_BODIES[routeName];
  if (raw !== undefined) {
    parameters.push({
      in: 'header',
      name: 'X-Filename',
      required: false,
      description: 'URI-encoded file name of the upload.',
      schema: { type: 'string' },
    });
    op.requestBody = {
      required: true,
      description: raw.description,
      content: { 'application/octet-stream': { schema: {} } },
    };
  } else if (def.body !== undefined) {
    op.requestBody = {
      required: true,
      content: { 'application/json': { schema: ref(table.nameOf.get(def.body) ?? '') } },
    };
  }
  if (parameters.length > 0) op.parameters = parameters;
  const responses = op.responses as JsonObject;
  const nonJson = NON_JSON_RESPONSES[routeName];
  if (def.response !== undefined) {
    if (nonJson !== undefined) throw new Error(`${routeName} has both a JSON and a raw response`);
    responses['200'] = {
      description: 'OK',
      content: { 'application/json': { schema: ref(table.nameOf.get(def.response) ?? '') } },
    };
  } else if (nonJson !== undefined) {
    const content: JsonObject = { schema: {} };
    if (routeName === 'events') content['x-event-schema'] = ref('ServerEvent');
    responses['200'] = {
      description: nonJson.description,
      content: { [nonJson.contentType]: content },
    };
  } else {
    responses['204'] = { description: 'No content' };
  }
  return op;
}

/** The OpenAPI 3.1 document, keys sorted. */
export function buildOpenApi(): Json {
  const table = componentTable();
  for (const name of [...Object.keys(NON_JSON_RESPONSES), ...Object.keys(RAW_BODIES)]) {
    if (!(name in routes)) throw new Error(`override for unknown route ${name}`);
  }
  const schemas = componentSchemas(table);
  const paths: Record<string, JsonObject> = {};
  for (const [routeName, def] of Object.entries(routes) as Array<[string, RouteDef]>) {
    const p = def.path.replace(/:([A-Za-z0-9_]+)/g, '{$1}');
    const item = (paths[p] ??= {});
    const method = def.method.toLowerCase();
    if (item[method] !== undefined) throw new Error(`duplicate operation ${def.method} ${p}`);
    item[method] = operation(routeName, def, table, schemas);
  }
  const version = /\/v(\d+)$/.exec(API_PREFIX)?.[1] ?? '1';
  return sortKeys({
    openapi: '3.1.1',
    jsonSchemaDialect: 'https://json-schema.org/draft/2020-12/schema',
    info: {
      title: 'Offtray HTTP API',
      version,
      description:
        'Generated from packages/contracts by scripts/export-openapi.ts. Do not edit. ' +
        'Paths are relative to the server URL. `GET /healthz` (outside the prefix) returns ' +
        '`Health` and is the only other endpoint. Unknown request fields are rejected.',
    },
    servers: [{ url: API_PREFIX }],
    paths,
    components: {
      schemas,
      securitySchemes: {
        session: {
          type: 'apiKey',
          in: 'cookie',
          name: SESSION_COOKIE,
          description: 'Session cookie; `__Host-offtray_session` on HTTPS origins.',
        },
        csrf: { type: 'apiKey', in: 'header', name: CSRF_HEADER },
      },
    },
    'x-synthesized-schemas': [...table.synthesized].sort(),
  });
}

/* ------------------------------------------------------------- examples */

/**
 * Coverage points of a schema: union options taken, nullable fields seen as
 * null and non-null, optional/default fields seen absent and present. Points
 * inside a nested component are attributed to that component, so examples of
 * any schema contribute to the coverage of the components they contain.
 */
function zdef(schema: z.ZodType): { type: string; [key: string]: unknown } {
  return (schema as unknown as { _zod: { def: { type: string; [key: string]: unknown } } })._zod
    .def;
}

function enumeratePoints(
  schema: z.ZodType,
  table: ComponentTable,
  root: string,
  at: string,
  out: Set<string>,
  top: boolean,
): void {
  if (!top && table.nameOf.has(schema)) return;
  const def = zdef(schema);
  const inner = def.innerType as z.ZodType;
  switch (def.type) {
    case 'nullable':
      out.add(`${root}${at} null`).add(`${root}${at} non-null`);
      enumeratePoints(inner, table, root, at, out, false);
      break;
    case 'optional':
    case 'default':
      out.add(`${root}${at} absent`).add(`${root}${at} present`);
      enumeratePoints(inner, table, root, at, out, false);
      break;
    case 'object':
      for (const [k, v] of Object.entries(def.shape as Record<string, z.ZodType>)) {
        enumeratePoints(v, table, root, `${at}.${k}`, out, false);
      }
      break;
    case 'array':
      enumeratePoints(def.element as z.ZodType, table, root, `${at}[]`, out, false);
      break;
    case 'record':
      enumeratePoints(def.valueType as z.ZodType, table, root, `${at}{}`, out, false);
      break;
    case 'union':
      (def.options as z.ZodType[]).forEach((option, i) => {
        out.add(`${root}${at} option ${i}`);
        enumeratePoints(option, table, root, `${at}|${i}`, out, false);
      });
      break;
    case 'pipe':
      enumeratePoints(def.in as z.ZodType, table, root, at, out, false);
      break;
    default:
      break;
  }
}

function visitPoints(
  schema: z.ZodType,
  value: unknown,
  table: ComponentTable,
  root: string,
  at: string,
  out: Set<string>,
  top: boolean,
): void {
  const named = table.nameOf.get(schema);
  if (!top && named !== undefined) {
    visitPoints(schema, value, table, named, '', out, true);
    return;
  }
  const def = zdef(schema);
  const inner = def.innerType as z.ZodType;
  switch (def.type) {
    case 'nullable':
      out.add(`${root}${at} ${value === null ? 'null' : 'non-null'}`);
      if (value !== null) visitPoints(inner, value, table, root, at, out, false);
      break;
    case 'optional':
    case 'default':
      out.add(`${root}${at} ${value === undefined ? 'absent' : 'present'}`);
      if (value !== undefined) visitPoints(inner, value, table, root, at, out, false);
      break;
    case 'object': {
      const obj = value as Record<string, unknown>;
      for (const [k, v] of Object.entries(def.shape as Record<string, z.ZodType>)) {
        visitPoints(v, obj[k], table, root, `${at}.${k}`, out, false);
      }
      break;
    }
    case 'array':
      for (const item of value as unknown[]) {
        visitPoints(def.element as z.ZodType, item, table, root, `${at}[]`, out, false);
      }
      break;
    case 'record':
      for (const item of Object.values(value as Record<string, unknown>)) {
        visitPoints(def.valueType as z.ZodType, item, table, root, `${at}{}`, out, false);
      }
      break;
    case 'union': {
      const options = def.options as z.ZodType[];
      const i = options.findIndex((option) => option.safeParse(value).success);
      if (i >= 0) {
        out.add(`${root}${at} option ${i}`);
        visitPoints(options[i] as z.ZodType, value, table, root, `${at}|${i}`, out, false);
      }
      break;
    }
    case 'pipe':
      visitPoints(def.in as z.ZodType, value, table, root, at, out, false);
      break;
    default:
      break;
  }
}

export interface ExampleProblem {
  schema: string;
  problem: string;
}

/** Every reason the hand-written examples are not acceptable (empty when they are). */
export function checkExamples(): ExampleProblem[] {
  const table = componentTable();
  const problems: ExampleProblem[] = [];
  const expected = new Set<string>();
  const seen = new Set<string>();
  for (const [name, schema] of table.byName) {
    enumeratePoints(schema, table, name, '', expected, true);
    const group = examples[name];
    if (group === undefined || group.entries.length === 0) {
      problems.push({ schema: name, problem: 'no example' });
      continue;
    }
    if (group.schema !== schema)
      problems.push({ schema: name, problem: 'examples bound to another schema' });
    const names = new Set<string>();
    for (const entry of group.entries) {
      if (names.has(entry.name))
        problems.push({ schema: name, problem: `duplicate example name ${entry.name}` });
      names.add(entry.name);
      const parsed = schema.safeParse(entry.value);
      if (!parsed.success) {
        problems.push({ schema: name, problem: `${entry.name}: ${parsed.error.message}` });
        continue;
      }
      visitPoints(schema, entry.value, table, name, '', seen, true);
      if (entry.canonical !== undefined) {
        const canonical = schema.safeParse(entry.canonical);
        if (!canonical.success) {
          problems.push({
            schema: name,
            problem: `${entry.name} canonical: ${canonical.error.message}`,
          });
        } else if (!isDeepStrictEqual(parsed.data, canonical.data)) {
          problems.push({
            schema: name,
            problem: `${entry.name}: canonical form parses to a different value`,
          });
        } else if (isDeepStrictEqual(entry.value, entry.canonical)) {
          problems.push({
            schema: name,
            problem: `${entry.name}: canonical equals value; omit it`,
          });
        }
      }
    }
  }
  for (const name of Object.keys(examples)) {
    if (!table.byName.has(name))
      problems.push({ schema: name, problem: 'examples for an unknown schema' });
  }
  for (const point of [...expected].sort()) {
    if (!seen.has(point)) {
      problems.push({
        schema: point.split(/[ .|[{]/)[0] ?? point,
        problem: `not covered: ${point}`,
      });
    }
  }
  return problems;
}

/** The examples document, keys sorted. Throws when the examples are not acceptable. */
export function buildExamples(): Json {
  const problems = checkExamples();
  if (problems.length > 0) {
    throw new Error(
      `examples are invalid:\n${problems.map((p) => `  ${p.schema}: ${p.problem}`).join('\n')}`,
    );
  }
  const schemas: Record<string, Json> = {};
  for (const [name, group] of Object.entries(examples)) {
    schemas[name] = group.entries.map((entry: ExampleEntry) => {
      const out: JsonObject = { name: entry.name, value: entry.value as Json };
      if (entry.canonical !== undefined) out.canonical = entry.canonical as Json;
      return out;
    });
  }
  return sortKeys({
    $comment:
      'Generated by packages/contracts/scripts/export-openapi.ts from scripts/examples.ts. ' +
      'Do not edit. Each value is valid for its schema; `canonical`, when present, is the ' +
      'normalised form a conforming serializer emits (defaults filled in, query numbers as ' +
      'numbers) and parses to the same value.',
    schemas,
  });
}

/* ---------------------------------------------------------------- output */

async function format(json: Json, filePath: string): Promise<string> {
  const options = (await prettier.resolveConfig(filePath)) ?? {};
  return prettier.format(JSON.stringify(json), { ...options, filepath: filePath, parser: 'json' });
}

/** Both files exactly as they must be committed. */
export async function renderFiles(): Promise<Record<string, string>> {
  return {
    [OPENAPI_PATH]: await format(buildOpenApi(), OPENAPI_PATH),
    [EXAMPLES_PATH]: await format(buildExamples(), EXAMPLES_PATH),
  };
}

async function main(): Promise<void> {
  const check = process.argv.includes('--check');
  const files = await renderFiles();
  let stale = false;
  for (const [file, content] of Object.entries(files)) {
    const rel = path.relative(PACKAGE_DIR, file);
    if (check) {
      const current = await readFile(file, 'utf8').catch(() => '');
      if (current !== content) {
        stale = true;
        console.error(`${rel} is stale: run \`pnpm --filter @offtray/contracts openapi\``);
      }
    } else {
      await writeFile(file, content);
      console.log(`wrote ${rel}`);
    }
  }
  if (stale) process.exitCode = 1;
}

if (process.argv[1] !== undefined && import.meta.url === pathToFileURL(process.argv[1]).href) {
  main().catch((error: unknown) => {
    console.error(error);
    process.exitCode = 1;
  });
}
