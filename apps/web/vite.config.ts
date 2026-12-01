import react from '@vitejs/plugin-react';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defineConfig, type Plugin } from 'vite';

/** Identity strings live in project.config.json; never hardcode a product name. */
const identity = JSON.parse(
  readFileSync(fileURLToPath(new URL('../../project.config.json', import.meta.url)), 'utf8'),
) as { displayName: string; version: string };

const identityPlugin = (): Plugin => ({
  name: 'offtray-identity',
  transformIndexHtml: (html) =>
    html.replace(
      '<title>%APP_NAME%</title>',
      `<title>${identity.displayName.replace(/[<&]/g, '')}</title>`,
    ),
});

// No dev-server proxy to a real server: it would keep `Host: localhost:5173`
// and the page's `Origin`, which the server's Host and Origin guards refuse by
// design. Develop against a real server with `vite build --watch` and the
// server's `--web-root` (see README), or against the fake API (`dev:fake`).
export default defineConfig(() => {
  return {
    plugins: [react(), identityPlugin()],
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
      target: ['safari17', 'chrome120', 'firefox120'],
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
