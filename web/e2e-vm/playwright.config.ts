import { defineConfig, devices } from '@playwright/test';

// Specs against the real controlroom-web inside the NixOS VM test (nix/tests/e2e.nix), which runs
// one spec at a time and serves its steps (see helpers.ts). Settings come from E2E_* variables:
// E2E_BASE_URL (the controller behind its TLS front, whose throwaway certificate the browser
// ignores), E2E_IDP (the mock OIDC provider), E2E_GATES (step files), E2E_OUTPUT (traces).
export default defineConfig({
  testDir: '.',
  // A scenario includes pi starts and an agent daemon restart.
  timeout: 10 * 60_000,
  expect: { timeout: 60_000 },
  workers: 1,
  retries: 0,
  reporter: [['list']],
  outputDir: process.env.E2E_OUTPUT ?? 'test-results',
  use: {
    ...devices['Desktop Chrome'],
    viewport: { width: 1440, height: 900 },
    baseURL: process.env.E2E_BASE_URL,
    ignoreHTTPSErrors: true,
    // Also for the service worker's script (Web Push).
    launchOptions: { args: ['--ignore-certificate-errors'] },
    trace: 'retain-on-failure',
    screenshot: 'only-on-failure',
    actionTimeout: 60_000,
  },
});
