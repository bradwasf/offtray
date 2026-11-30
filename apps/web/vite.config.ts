import react from '@vitejs/plugin-react';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defineConfig, loadEnv, type Plugin } from 'vite';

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

export default defineConfig(({ mode }) => {
  const env = loadEnv(mode, process.cwd(), '');
  // Optional: proxy /api to a locally running server during `vite dev` (no fake API).
  const apiTarget = env.OFFTRAY_API_TARGET;
  return {
    plugins: [react(), identityPlugin()],
    define: {
      __APP_NAME__: JSON.stringify(identity.displayName),
      __APP_VERSION__: JSON.stringify(identity.version),
    },
    server: {
      port: 5173,
      strictPort: false,
      proxy: apiTarget ? { '/api': { target: apiTarget, changeOrigin: false } } : undefined,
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
