// The site build: render the pages from repository data, stage them with the
// stylesheet and the screenshot variants, let Vite bundle and fingerprint the
// assets, then check the output. Used by scripts/build.ts and the tests.
import { createHash } from 'node:crypto';
import { copyFile, mkdir, readFile, readdir, rm, writeFile } from 'node:fs/promises';
import { createRequire } from 'node:module';
import { dirname, join, relative, resolve } from 'node:path';
import { build as viteBuild } from 'vite';
import { type OutputProblem, checkOutput } from './check/output';
import { REPO_ROOT, WEBSITE_DIR, readRepoFile } from './data/repo';
import { type SiteData, loadSiteData } from './data/site';
import { decodePng, encodePng, resizeToWidth } from './images/png';
import {
  SCREENSHOT_DIR,
  SHOTS,
  pngSize,
  shotFile,
  variantFile,
  variantWidths,
} from './render/shots';
import { renderSite } from './render/site';

export interface BuildOptions {
  /** Output directory (default `apps/website/dist`). */
  readonly outDir?: string;
  /** Path prefix the site is served under (default `/`). */
  readonly base?: string;
  /** Staging directory (default `apps/website/build/stage`). */
  readonly stageDir?: string;
}

export interface BuildResult {
  readonly outDir: string;
  readonly site: SiteData;
  readonly pages: readonly string[];
  readonly problems: readonly OutputProblem[];
}

/** Bump when the resizer changes so cached variants are regenerated. */
const RESIZER_VERSION = '1';
const CACHE_DIR = join(WEBSITE_DIR, 'node_modules/.cache/offtray-website');

export function projectLicense(): string {
  const pkg = JSON.parse(readRepoFile('package.json')) as { license?: unknown };
  if (typeof pkg.license !== 'string' || pkg.license === '') {
    throw new Error('package.json has no license field');
  }
  return pkg.license;
}

async function writeVariant(source: Uint8Array, width: number, target: string): Promise<void> {
  const key = createHash('sha256')
    .update(`${RESIZER_VERSION}:${width}:`)
    .update(source)
    .digest('hex');
  const cached = join(CACHE_DIR, `${key}.png`);
  try {
    await copyFile(cached, target);
    return;
  } catch {
    // Not cached yet.
  }
  const png = encodePng(resizeToWidth(decodePng(source), width));
  await mkdir(CACHE_DIR, { recursive: true });
  await writeFile(cached, png);
  await writeFile(target, png);
}

/** Copies each screenshot the pages use and writes its smaller variants. */
async function stageScreenshots(stageDir: string): Promise<void> {
  const dir = join(stageDir, 'shots');
  await mkdir(dir, { recursive: true });
  const jobs: Promise<void>[] = [];
  for (const shot of Object.values(SHOTS)) {
    for (const theme of shot.themes) {
      const file = shotFile(shot.name, theme);
      const source = await readFile(join(REPO_ROOT, SCREENSHOT_DIR, file));
      await writeFile(join(dir, file), source);
      for (const w of variantWidths(pngSize(file).width)) {
        jobs.push(writeVariant(source, w, join(dir, variantFile(shot.name, theme, w))));
      }
    }
  }
  await Promise.all(jobs);
}

async function listHtml(dir: string, root = dir): Promise<string[]> {
  const out: string[] = [];
  for (const entry of await readdir(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) out.push(...(await listHtml(full, root)));
    else if (entry.name.endsWith('.html')) out.push(relative(root, full));
  }
  return out.sort();
}

export async function buildSite(options: BuildOptions = {}): Promise<BuildResult> {
  const outDir = resolve(options.outDir ?? join(WEBSITE_DIR, 'dist'));
  const stageDir = resolve(options.stageDir ?? join(WEBSITE_DIR, 'build/stage'));
  const site = loadSiteData({ base: options.base });

  await rm(stageDir, { recursive: true, force: true });
  await mkdir(stageDir, { recursive: true });
  const rendered = renderSite(site, projectLicense());
  for (const [file, html] of rendered) {
    const target = join(stageDir, file);
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, html);
  }
  await copyFile(join(WEBSITE_DIR, 'src/site.css'), join(stageDir, 'site.css'));
  await stageScreenshots(stageDir);

  const input = Object.fromEntries(
    [...rendered.keys()].map((file) => [file.replace(/\.html$/, ''), join(stageDir, file)]),
  );
  await viteBuild({
    configFile: false,
    root: stageDir,
    base: site.base,
    publicDir: join(WEBSITE_DIR, 'public'),
    // The staged stylesheet may live outside this package; resolve the shared tokens from here.
    resolve: {
      alias: {
        '@offtray/ui/tokens.css': createRequire(join(WEBSITE_DIR, 'package.json')).resolve(
          '@offtray/ui/tokens.css',
        ),
      },
    },
    logLevel: 'warn',
    build: {
      outDir,
      emptyOutDir: true,
      // Every asset is a file of its own: a data: URI would be blocked by the CSP.
      assetsInlineLimit: 0,
      modulePreload: { polyfill: false },
      reportCompressedSize: false,
      rollupOptions: { input },
    },
  });

  const pages = await listHtml(outDir);
  const problems = checkOutput({ outDir, base: site.base, identity: site.identity });
  return { outDir, site, pages, problems };
}
