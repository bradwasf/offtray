import { defineConfig, devices } from '@playwright/test';

/**
 * The real-server suite. Every test starts its own `offtray-server` (fresh
 * temporary data directory, key files, demo accounts, free loopback port)
 * through the fixtures in `support/fixtures.ts`; nothing is shared between
 * tests and no request leaves the machine (see `support/network.ts`).
 */
export default defineConfig({
  testDir: './specs',
  globalSetup: './support/global-setup.ts',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: 0,
  workers: process.env.OFFTRAY_E2E_WORKERS ? Number(process.env.OFFTRAY_E2E_WORKERS) : 4,
  reporter: [['list']],
  timeout: 60_000,
  expect: { timeout: 10_000 },
  use: {
    trace: 'retain-on-failure',
    viewport: { width: 1440, height: 900 },
    reducedMotion: 'reduce',
    // Loopback HTTP: the server's own origin, never a proxy.
    bypassCSP: false,
  },
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'], viewport: { width: 1440, height: 900 } },
    },
    {
      name: 'webkit',
      use: { ...devices['Desktop Safari'], viewport: { width: 1440, height: 900 } },
    },
  ],
});
