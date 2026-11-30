import { defineConfig } from '@playwright/test';

/** Design captures of the setup window against the in-memory mock backend.
 * Output: apps/desktop/screenshots/ (git-ignored). WebKit is the engine of
 * the app's WKWebView. */
export default defineConfig({
  testDir: 'e2e',
  outputDir: '../test-results',
  fullyParallel: true,
  reporter: [['list']],
  use: {
    baseURL: 'http://localhost:5183',
    viewport: { width: 820, height: 640 },
    deviceScaleFactor: 2,
    screenshot: 'off',
  },
  projects: [{ name: 'webkit', use: { browserName: 'webkit' } }],
  webServer: {
    command: 'VITE_DESKTOP_MOCK=1 corepack pnpm exec vite --config ui/vite.config.ts',
    cwd: '..',
    url: 'http://localhost:5183',
    reuseExistingServer: false,
    timeout: 60_000,
  },
});
