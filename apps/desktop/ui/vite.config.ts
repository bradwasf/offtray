import react from '@vitejs/plugin-react';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

/** Identity strings live in project.config.json; never hardcode a product name. */
const identity = JSON.parse(
  readFileSync(fileURLToPath(new URL('../../../project.config.json', import.meta.url)), 'utf8'),
) as { displayName: string; version: string; repositoryUrl: string };

export default defineConfig({
  root: fileURLToPath(new URL('.', import.meta.url)),
  plugins: [
    react(),
    {
      name: 'offtray-identity',
      transformIndexHtml: (html) =>
        html.replace('%APP_NAME%', identity.displayName.replace(/[<&]/g, '')),
    },
  ],
  define: {
    __APP_NAME__: JSON.stringify(identity.displayName),
  },
  clearScreen: false,
  server: { port: 5183, strictPort: true, host: 'localhost' },
  preview: { port: 5184, strictPort: true, host: 'localhost' },
  build: {
    outDir: 'dist',
    emptyOutDir: true,
    target: ['safari17'],
    sourcemap: false,
    assetsInlineLimit: 0,
  },
  test: {
    environment: 'jsdom',
    include: ['test/**/*.test.{ts,tsx}'],
    setupFiles: ['test/setup.ts'],
  },
});
