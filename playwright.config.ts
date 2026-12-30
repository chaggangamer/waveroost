import { defineConfig } from '@playwright/test';

/**
 * T2 browser E2E (F2/F5 layout + queue behaviour): runs the Vite dev
 * server and drives the app with a FAKE YouTube IFrame API plus a mocked
 * Tauri IPC bridge (see e2e/fakeYouTube.ts). Real YouTube is never
 * contacted (T4 stays manual).
 *
 * Run with: npx playwright test --project=chromium
 */
export default defineConfig({
  testDir: './e2e',
  // 90 s: the cloud-synced workspace makes the first page load alone take ~40 s.
  timeout: 90_000,
  retries: 0,
  fullyParallel: false,
  workers: 1,
  projects: [{ name: 'chromium', use: { browserName: 'chromium' } }],
  use: {
    // 127.0.0.1, not localhost: the dev server binds IPv6 '::1' only on
    // this machine and Chromium's localhost fallback to IPv6 hangs.
    baseURL: 'http://127.0.0.1:1420',
    // Headed: the matching headless-shell build is not installed; a
    // visible window is fine for E2E. WAVEROOST_CHROMIUM optionally
    // points at an installed Chromium executable when the Playwright
    // registry's own revision is locked by another process.
    headless: false,
    viewport: { width: 1280, height: 720 },
    launchOptions: {
      args: ['--window-size=1280,800'],
      ...(process.env.WAVEROOST_CHROMIUM
        ? { executablePath: process.env.WAVEROOST_CHROMIUM }
        : {}),
    },
  },
  webServer: {
    command: 'npm run dev -- --strictPort --host 127.0.0.1',
    url: 'http://127.0.0.1:1420',
    reuseExistingServer: false,
    timeout: 60_000,
  },
});
