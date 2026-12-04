// Desktop-layout Dashboard pane (T3): stat tiles, running session tray and
// history list at 1440 and 1920 viewport widths, using the fake connection.
import { expect, test } from '@playwright/test'
import { prepare } from './helpers'

const DESKTOP_1440 = { width: 1440, height: 900 }
const DESKTOP_1920 = { width: 1920, height: 1080 }

async function openDashboard(page: Parameters<typeof prepare>[0], viewport: { width: number; height: number }) {
  await prepare(page, { token: true })
  await page.setViewportSize(viewport)
  // `layout=desktop` opts in to the desktop layout and skips OTP re-entry.
  await page.goto('/controller.html?fixture=default&layout=desktop#/dashboard')
  // Wait for the dashboard pane to be active.
  await expect(page.locator('[data-pane="left"] [data-pane-key="dashboard"]')).toBeVisible()
}

for (const [label, vp] of [['1440', DESKTOP_1440], ['1920', DESKTOP_1920]] as const) {
  test.describe(`dashboard pane @ ${label}`, () => {
    test.use({ viewport: vp })

    test('stat tiles are visible', async ({ page }) => {
      await openDashboard(page, vp)
      // i18n keys are not translated in the controller fixture; Playwright's
      // default name match is case-insensitive substring, so 'sessions' matches
      // aria-label="dashboard.stat.sessions.title" and so on.
      await expect(page.getByRole('region', { name: 'sessions' })).toBeVisible()
      await expect(page.getByRole('link', { name: 'quota' })).toBeVisible()
      await expect(page.getByRole('link', { name: 'resources' })).toBeVisible()
      await expect(page.getByRole('region', { name: 'today' })).toBeVisible()
    })

    test('running session row appears in the tray', async ({ page }) => {
      await openDashboard(page, vp)
      // The fixture has run-alpha ("Fix the login redirect") with status running.
      await expect(page.getByText('Fix the login redirect').first()).toBeVisible()
    })

    test('history panel shows finished runs', async ({ page }) => {
      await openDashboard(page, vp)
      // run-beta finished today (2026-06-01T09:30) — in history.
      await expect(page.getByText('Add pagination to the orders API').first()).toBeVisible()
    })

    test('clicking a history run opens its session tab', async ({ page }) => {
      await openDashboard(page, vp)
      await page.getByText('Add pagination to the orders API').first().click()
      // The run pane loads (project tab opens).
      await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
    })
  })
}
