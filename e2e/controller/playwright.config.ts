// Playwright harness for the Controller web client (controller.html).
// `vite --mode fake` swaps the relay connection for the fixture-replaying fake
// (src/controller/testing/fakeConnection.ts), so no Host or relay is needed.
// Run: pnpm test:e2e:controller   (add --update-snapshots to re-baseline)
import { defineConfig, devices } from '@playwright/test'

// CONTROLLER_E2E_PORT: run several worktrees' suites side by side.
const PORT = Number(process.env.CONTROLLER_E2E_PORT) || 1430

export default defineConfig({
  testDir: '.',
  snapshotPathTemplate: '{testDir}/__screenshots__/{testFilePath}/{arg}{ext}',
  fullyParallel: true,
  forbidOnly: !!process.env.CI,
  reporter: process.env.CI ? 'line' : 'list',
  expect: {
    // The phone layout must not move by a pixel across refactors.
    toHaveScreenshot: { maxDiffPixels: 0, animations: 'disabled', caret: 'hide' },
  },
  use: {
    baseURL: `http://localhost:${PORT}`,
    locale: 'en-US',
    timezoneId: 'UTC',
    colorScheme: 'dark',
    // The desktop layout's chat motion (and every other CSS motion) is off
    // under reduced motion: no transition can make an assertion or a
    // screenshot race an animation.
    reducedMotion: 'reduce',
    serviceWorkers: 'block',
  },
  projects: [{ name: 'chromium', use: { ...devices['Desktop Chrome'] } }],
  webServer: {
    command: `pnpm exec vite --mode fake --port ${PORT} --strictPort`,
    url: `http://localhost:${PORT}/controller.html`,
    reuseExistingServer: !process.env.CI,
    timeout: 120_000,
  },
})
