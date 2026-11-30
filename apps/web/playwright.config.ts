import { defineConfig, devices } from '@playwright/test';

/**
 * E2E runs against the production build made with the fake API compiled in
 * (`pnpm build:e2e` -> build/e2e), served by `vite preview`. No network access
 * is needed; any request to a sentinel host fails the isolation suite.
 */
const PORT = 4317;

export default defineConfig({
  testDir: './e2e',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  retries: process.env.CI ? 1 : 0,
  reporter: [['list']],
  timeout: 30_000,
  expect: { timeout: 5_000 },
  use: {
    baseURL: `http://127.0.0.1:${PORT}`,
    trace: 'retain-on-failure',
    viewport: { width: 1440, height: 900 },
    reducedMotion: 'reduce',
  },
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'], viewport: { width: 1440, height: 900 } },
      testIgnore: /screenshots\.spec/,
    },
    {
      name: 'webkit',
      use: { ...devices['Desktop Safari'], viewport: { width: 1440, height: 900 } },
      testIgnore: /screenshots\.spec/,
    },
    {
      name: 'screenshots',
      use: {
        ...devices['Desktop Safari'],
        viewport: { width: 1440, height: 900 },
        deviceScaleFactor: 2,
      },
      testMatch: /screenshots\.spec/,
    },
  ],
  webServer: {
    command: `corepack pnpm exec vite preview --outDir build/e2e --port ${PORT} --strictPort --host 127.0.0.1`,
    url: `http://127.0.0.1:${PORT}`,
    reuseExistingServer: !process.env.CI,
    timeout: 30_000,
  },
});
