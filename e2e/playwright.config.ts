import { defineConfig } from '@playwright/test';

// SERIAL by construction: one app window, one CDP endpoint (:9224). Two drivers
// on the same window corrupts both. Do NOT enable sharding or parallelism.
//
// This config attaches to the running WebView2 via a custom CDP fixture
// (fixtures/app.ts). It never launches or downloads a browser, so no `projects`
// with a browserName are defined — that would trigger a Chromium launch.
const isCI = !!process.env.CI;

export default defineConfig({
  testDir: './tests',
  outputDir: './.artifacts',
  fullyParallel: false,
  workers: 1,
  forbidOnly: isCI,
  retries: isCI ? 1 : 0, // local:0 surfaces flake immediately; CI:1 is a report-only detection net
  timeout: isCI ? 60_000 : 30_000,
  globalSetup: './global-setup.ts',
  globalTeardown: './global-teardown.ts',
  expect: {
    timeout: isCI ? 10_000 : 5_000,
  },
  use: {
    actionTimeout: isCI ? 10_000 : 5_000,
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
  },
  reporter: [
    ['list'],
    ['html', { outputFolder: './.report', open: 'never' }],
  ],
});
