import { defineConfig, devices } from '@playwright/test';

/**
 * Smoke tests over the built site (`build/e2e`, made by `pnpm test:e2e`
 * under a project-site base path), served by `vite preview`. No network
 * access: any request to another origin fails the test.
 */
const PORT = 4319;
export const BASE = '/site-e2e/';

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
    reducedMotion: 'reduce',
  },
  projects: [
    { name: 'chromium', use: { ...devices['Desktop Chrome'] } },
    { name: 'webkit', use: { ...devices['Desktop Safari'] } },
  ],
  webServer: {
    command: `corepack pnpm exec vite preview --outDir build/e2e --base ${BASE} --port ${PORT} --strictPort --host 127.0.0.1`,
    url: `http://127.0.0.1:${PORT}${BASE}`,
    reuseExistingServer: !process.env.CI,
    timeout: 30_000,
  },
});
