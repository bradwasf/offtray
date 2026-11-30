import react from '@vitejs/plugin-react';
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { defineConfig } from 'vitest/config';

const identity = JSON.parse(
  readFileSync(fileURLToPath(new URL('../../project.config.json', import.meta.url)), 'utf8'),
) as { displayName: string; version: string };

export default defineConfig({
  plugins: [react()],
  define: {
    __APP_NAME__: JSON.stringify(identity.displayName),
    __APP_VERSION__: JSON.stringify(identity.version),
  },
  test: {
    environment: 'jsdom',
    include: ['test/**/*.test.{ts,tsx}'],
    setupFiles: ['test/setup.ts'],
  },
});
