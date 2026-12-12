// Tests for the new run settings phone panel (engine picker, model chips).
// Fixture: fixtures/run-settings.json — a fetched (pre-start) session with
// `settings_driven_runs` and `pre_start_engine` host features enabled.
import { expect, test } from '@playwright/test'
import { PHONE, prepare } from './helpers'

test.describe('run settings panel @ phone', () => {
  test.use({ viewport: PHONE })

  async function openFreshRun(page: Parameters<typeof prepare>[0]) {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=run-settings')
    // Wait for connection (tab bar appears)
    await expect(page.getByRole('tablist')).toBeVisible({ timeout: 10000 })
    // Navigate to Sessions tab (the inbox is empty in this fixture)
    await page.getByRole('tab', { name: 'Sessions' }).click()
    // The sessions list groups by project — click demo-app to expand
    await expect(page.getByText('demo-app').first()).toBeVisible({ timeout: 5000 })
    await page.getByRole('button', { name: /demo-app/i }).first().click()
    // Click the fetched run
    await expect(page.getByText('New feature work').first()).toBeVisible({ timeout: 5000 })
    await page.getByText('New feature work').first().click()
    // Session view should open — wait for the settings chip (settings_driven_runs enabled)
    await expect(page.locator('[data-testid="settings-chip"]')).toBeVisible({ timeout: 7000 })
  }

  test('settings chip shows engine label for fetched run', async ({ page }) => {
    await openFreshRun(page)
    const chip = page.locator('[data-testid="settings-chip"]')
    await expect(chip).toBeVisible()
    // It shows "Claude" (the engine)
    await expect(chip).toContainText('Claude')
  })

  test('settings panel opens on chip click and shows engine segment', async ({ page }) => {
    await openFreshRun(page)
    const chip = page.locator('[data-testid="settings-chip"]')
    await chip.click()
    // The panel should show engine section with radiogroup
    const engineGroup = page.getByRole('radiogroup', { name: /Engine/i })
    await expect(engineGroup).toBeVisible({ timeout: 3000 })
    // Should have Claude and Codex options
    await expect(engineGroup.getByRole('radio', { name: /Claude/i })).toBeVisible()
    await expect(engineGroup.getByRole('radio', { name: /Codex/i })).toBeVisible()
    // Both are enabled for fetched (pre-start) runs
    await expect(engineGroup.getByRole('radio', { name: /Claude/i })).not.toBeDisabled()
    await expect(engineGroup.getByRole('radio', { name: /Codex/i })).not.toBeDisabled()
  })

  test('settings panel shows model chips for settings-driven host', async ({ page }) => {
    await openFreshRun(page)
    const chip = page.locator('[data-testid="settings-chip"]')
    await chip.click()
    // The model section with Default chip should be visible
    const modelGroup = page.getByRole('radiogroup', { name: /Model/i })
    await expect(modelGroup).toBeVisible({ timeout: 3000 })
    // Default chip is selected
    await expect(modelGroup.getByRole('radio').first()).toContainText('Default')
  })
})
