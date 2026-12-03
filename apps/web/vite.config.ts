import react from '@vitejs/plugin-react';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { createHash } from 'node:crypto';
import { build, defineConfig, type Plugin } from 'vite';

/** Identity strings live in project.config.json; never hardcode a product name. */
const identity = JSON.parse(
  readFileSync(fileURLToPath(new URL('../../project.config.json', import.meta.url)), 'utf8'),
) as Identity;

interface Identity {
  displayName: string;
  version: string;
}

/* ------------------------------------------------------------------ PWA */
/*
 * The installable web app: emits `manifest.webmanifest` and builds the
 * service worker (`src/sw/sw.ts`) into `sw.js` with the exact list of files
 * it may keep, after the app's own bundle is known.
 *
 * - Identity (name) comes from project.config.json; colours from the design
 *   tokens.
 * - The precache list is the shell document (`/`), the manifest and every
 *   content-hashed file under `assets/`. Nothing else.
 * - The build id is a hash of that list and of the shell document, so every
 *   change to the shell produces a different worker, which the browser then
 *   installs next to the old one (see `src/pwa/register.ts`).
 */

/**
 * Browser chrome colours: the dark and light theme backgrounds, read from the
 * design tokens (`tokens.css` is generated from `@offtray/ui`'s tokens.ts).
 */
function themeBackground(theme: 'dark' | 'light'): string {
  const css = readFileSync(
    fileURLToPath(new URL('../../packages/ui/src/tokens.css', import.meta.url)),
    'utf8',
  );
  const block = css.split(`:root[data-theme='${theme}'] {`)[1] ?? '';
  const bg = /--bg:\s*(#[0-9a-f]{6})\s*;/i.exec(block.split('}')[0] ?? '')?.[1];
  if (!bg) throw new Error(`no --bg token for the ${theme} theme`);
  return bg;
}
const THEME_COLORS = { dark: themeBackground('dark'), light: themeBackground('light') };

/** Icons, generated into public/icons (see the README). */
const ICONS = [
  { src: '/icons/icon-192.png', sizes: '192x192', type: 'image/png', purpose: 'any' },
  { src: '/icons/icon-512.png', sizes: '512x512', type: 'image/png', purpose: 'any' },
  { src: '/icons/icon-maskable-512.png', sizes: '512x512', type: 'image/png', purpose: 'maskable' },
] as const;

function webManifest(identity: Identity): Record<string, unknown> {
  return {
    id: '/',
    name: identity.displayName,
    short_name: identity.displayName,
    description: `${identity.displayName}: your mail, from your own server.`,
    lang: 'en',
    dir: 'auto',
    start_url: '/',
    scope: '/',
    display: 'standalone',
    orientation: 'any',
    background_color: THEME_COLORS.dark,
    theme_color: THEME_COLORS.dark,
    categories: ['productivity'],
    prefer_related_applications: false,
    icons: ICONS,
  };
}

const SW_ENTRY = fileURLToPath(new URL('./src/sw/sw.ts', import.meta.url));

async function buildWorker(
  define: Record<string, string>,
  target: string | string[],
): Promise<string> {
  const result = await build({
    configFile: false,
    root: fileURLToPath(new URL('.', import.meta.url)),
    logLevel: 'warn',
    publicDir: false,
    define,
    build: {
      write: false,
      target,
      minify: true,
      sourcemap: false,
      copyPublicDir: false,
      emptyOutDir: false,
      rolldownOptions: {
        input: SW_ENTRY,
        output: { format: 'iife', entryFileNames: 'sw.js' },
      },
    },
  });
  const outputs = Array.isArray(result) ? result : [result];
  for (const out of outputs) {
    if (!('output' in out)) continue;
    for (const chunk of out.output) if (chunk.type === 'chunk' && chunk.isEntry) return chunk.code;
  }
  throw new Error('service worker build produced no entry chunk');
}

function pwaPlugin(identity: Identity, target: string | string[]): Plugin {
  const manifest = `${JSON.stringify(webManifest(identity), null, 2)}\n`;
  return {
    name: 'offtray-pwa',
    apply: 'build',
    enforce: 'post',
    async generateBundle(_options, bundle) {
      this.emitFile({ type: 'asset', fileName: 'manifest.webmanifest', source: manifest });
      const index = bundle['index.html'];
      if (!index || index.type !== 'asset') throw new Error('index.html is not in the bundle');
      const html = typeof index.source === 'string' ? index.source : Buffer.from(index.source);
      const assets = Object.keys(bundle)
        .filter((f) => f.startsWith('assets/') && !f.endsWith('.map'))
        .map((f) => `/${f}`)
        .sort();
      const precache = ['/', '/manifest.webmanifest', ...assets];
      const hash = createHash('sha256').update(html).update(manifest);
      for (const a of assets) hash.update(`\n${a}`);
      const buildId = hash.digest('hex').slice(0, 16);
      const code = await buildWorker(
        {
          __PRECACHE__: JSON.stringify(precache),
          __BUILD_ID__: JSON.stringify(buildId),
          __APP_NAME__: JSON.stringify(identity.displayName),
        },
        target,
      );
      this.emitFile({ type: 'asset', fileName: 'sw.js', source: code });
    },
  };
}

const identityPlugin = (): Plugin => ({
  name: 'offtray-identity',
  transformIndexHtml: (html) =>
    html
      .replaceAll('%APP_NAME%', identity.displayName.replace(/[<&"]/g, ''))
      .replaceAll('%THEME_DARK%', THEME_COLORS.dark)
      .replaceAll('%THEME_LIGHT%', THEME_COLORS.light),
});

const TARGET = ['safari17', 'chrome120', 'firefox120'];

// No dev-server proxy to a real server: it would keep `Host: localhost:5173`
// and the page's `Origin`, which the server's Host and Origin guards refuse by
// design. Develop against a real server with `vite build --watch` and the
// server's `--web-root` (see README), or against the fake API (`dev:fake`).
export default defineConfig(() => {
  return {
    plugins: [react(), identityPlugin(), pwaPlugin(identity, TARGET)],
    define: {
      __APP_NAME__: JSON.stringify(identity.displayName),
      __APP_VERSION__: JSON.stringify(identity.version),
    },
    server: {
      port: 5173,
      strictPort: false,
    },
    preview: { port: 4317, strictPort: true },
    build: {
      target: TARGET,
      sourcemap: false,
      // Keep the inline-asset threshold small: the server's CSP should not need data: for scripts or styles.
      assetsInlineLimit: 0,
      chunkSizeWarningLimit: 400,
      rolldownOptions: {
        output: {
          // Stable vendor chunks: better caching across app updates and an honest size breakdown.
          codeSplitting: {
            groups: [
              { name: 'vendor-react', test: /node_modules[\\/](react|react-dom|scheduler)[\\/]/ },
              { name: 'vendor-zod', test: /node_modules[\\/]zod[\\/]/ },
              { name: 'vendor-radix', test: /node_modules[\\/]@radix-ui[\\/]/ },
              { name: 'vendor-tanstack', test: /node_modules[\\/]@tanstack[\\/]/ },
              { name: 'vendor-icons', test: /node_modules[\\/]lucide-react[\\/]/ },
            ],
          },
        },
      },
    },
  };
});
