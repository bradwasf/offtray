// Re-checks an already built site (links, assets, CSP, external requests).
//
//   pnpm --filter @offtray/website check:output [--out DIR] [--base /path/]
import { join } from 'node:path';
import { checkOutput } from '../src/check/output';
import { WEBSITE_DIR, loadIdentity } from '../src/data/repo';
import { normalizeBase } from '../src/data/site';

function option(name: string): string | undefined {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

const outDir = option('--out') ?? join(WEBSITE_DIR, 'dist');
const base = normalizeBase(option('--base') ?? process.env.OFFTRAY_SITE_BASE);
const problems = checkOutput({ outDir, base, identity: loadIdentity() });
for (const p of problems) console.error(`${p.file}: ${p.message}`);
if (problems.length > 0) process.exit(1);
console.log(`website: ${outDir} checked, no problems`);
