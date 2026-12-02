// Builds the static website.
//
//   pnpm --filter @offtray/website build [--out DIR] [--base /path/]
//
// The base path defaults to $OFFTRAY_SITE_BASE, then `/`. GitHub Pages
// project sites need `/<repo>/`; the Pages workflow passes the path that
// actions/configure-pages reports, which is `/` for a custom domain.
import { buildSite } from '../src/build';

function option(name: string): string | undefined {
  const i = process.argv.indexOf(name);
  return i >= 0 ? process.argv[i + 1] : undefined;
}

const started = Date.now();
const result = await buildSite({
  outDir: option('--out'),
  base: option('--base') ?? process.env.OFFTRAY_SITE_BASE,
});
if (result.problems.length > 0) {
  console.error(`website: ${result.problems.length} problem(s) in the built output:`);
  for (const p of result.problems) console.error(`  ${p.file}: ${p.message}`);
  process.exit(1);
}
console.log(
  `website: ${result.pages.length} pages in ${result.outDir} (base ${result.site.base}), output checked, ${Date.now() - started} ms`,
);
