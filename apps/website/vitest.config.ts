import { defineConfig } from 'vitest/config';

export default defineConfig({
  test: {
    environment: 'node',
    include: ['test/**/*.test.{ts,tsx}'],
    // The output test runs the whole build, screenshots included.
    testTimeout: 120_000,
    hookTimeout: 120_000,
  },
});
