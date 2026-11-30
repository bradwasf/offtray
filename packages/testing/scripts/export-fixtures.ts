/**
 * Usage: pnpm --filter @offtray/testing fixtures:export
 *
 * Regenerates the fixture packs and `SHA256SUMS` in `<repo>/fixtures/`.
 * Output is deterministic (fixed seed and reference time), so a second run
 * changes nothing. This script never reads the wall clock.
 */
import { mkdirSync, readdirSync, rmSync, writeFileSync } from 'node:fs';
import { dirname, join, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';
import { buildFixturePacks } from '../src/export/packs';

const repoRoot = resolve(dirname(fileURLToPath(import.meta.url)), '../../..');
const outDir = join(repoRoot, 'fixtures');
mkdirSync(outDir, { recursive: true });

const files = await buildFixturePacks();
// Remove generated files that are no longer produced; README.md is hand-written and stays.
for (const name of readdirSync(outDir)) {
  if ((name.endsWith('.json') || name === 'SHA256SUMS') && !files.has(name)) {
    rmSync(join(outDir, name));
  }
}
for (const [name, text] of files) {
  writeFileSync(join(outDir, name), text, 'utf8');
  console.log(`${name}  ${Buffer.byteLength(text, 'utf8')} bytes`);
}
