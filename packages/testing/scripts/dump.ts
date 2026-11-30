/**
 * Usage:
 *   pnpm --filter @offtray/testing demo:dump <output-dir> [--dataset demo|empty|large|edge]
 *        [--persona personal|work] [--seed <seed>] [--now <ISO instant>] [--count <n>]
 *        [--large-attachment-bytes <n>]
 *
 * The output directory is required and, as a safety net, may not lie inside
 * this repository (generated mail must never be committed). Relative paths
 * resolve against the directory pnpm was started from. `--now` defaults to
 * the current time: this CLI is the only place that reads the wall clock.
 */
import { realpathSync } from 'node:fs';
import { basename, dirname, isAbsolute, join, relative, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { dumpDataset } from '../src/dump';
import type { DatasetName, Persona } from '../src/types';

function fail(message: string): never {
  console.error(`demo:dump: ${message}`);
  process.exit(2);
}

const args = process.argv.slice(2).filter((a) => a !== '--');
const flags = new Map<string, string>();
const positional: string[] = [];
for (let i = 0; i < args.length; i++) {
  const a = args[i] as string;
  if (a.startsWith('--')) {
    const value = args[i + 1];
    if (value === undefined) fail(`missing value for ${a}`);
    flags.set(a.slice(2), value);
    i++;
  } else positional.push(a);
}

const out = positional[0];
if (!out) fail('an output directory is required, e.g. demo:dump /tmp/demo-mail');
const base = process.env.INIT_CWD ?? process.cwd();
const target = isAbsolute(out) ? out : resolve(base, out);

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
/** realpath of the nearest existing ancestor, with the missing tail re-appended. */
function realish(p: string): string {
  const tail: string[] = [];
  let cur = p;
  for (;;) {
    try {
      return join(realpathSync(cur), ...tail.reverse());
    } catch {
      const parent = dirname(cur);
      if (parent === cur) return p;
      tail.push(basename(cur));
      cur = parent;
    }
  }
}
const rel = relative(realish(repoRoot), realish(target));
if (rel === '' || (!rel.startsWith('..') && !isAbsolute(rel))) {
  fail('refusing to write inside the repository; choose a directory outside it');
}

const dataset = (flags.get('dataset') ?? 'demo') as DatasetName;
if (!['demo', 'empty', 'large', 'edge'].includes(dataset)) fail(`unknown dataset ${dataset}`);
const persona = (flags.get('persona') ?? 'personal') as Persona;
if (!['personal', 'work'].includes(persona)) fail(`unknown persona ${persona}`);
const nowFlag = flags.get('now');
const now = nowFlag ? Date.parse(nowFlag) : Date.now();
if (Number.isNaN(now)) fail('--now must be an ISO 8601 instant');
const count = flags.has('count') ? Number(flags.get('count')) : undefined;
const largeAttachmentBytes = flags.has('large-attachment-bytes')
  ? Number(flags.get('large-attachment-bytes'))
  : undefined;

const result = await dumpDataset(target, {
  dataset,
  persona,
  seed: flags.get('seed'),
  now,
  count,
  largeAttachmentBytes,
});
console.log(`Wrote ${result.files} messages (${result.bytes} bytes) to ${result.directory}`);
