// Tests for the new run settings phone panel (engine picker, model chips).
// Fixture: fixtures/run-settings.json — a fetched (pre-start) session with
// `settings_driven_runs` and `pre_start_engine` host features enabled.
import { expect, test } from '@playwright/test'
import { PHONE, prepare } from './helpers'
import type { Page } from '@playwright/test'

test.describe('run settings panel @ phone', () => {
  test.use({ viewport: PHONE })

  async function openFreshRun(page: Parameters<typeof prepare>[0]) {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=run-settings')
    // Wait for connection (tab bar appears)
    await expect(page.getByRole('tablist')).toBeVisible({ timeout: 10000 })
    // Navigate to the project's sessions (the inbox is empty in this fixture)
    await page.getByRole('tab', { name: 'Project' }).click()
    await expect(page.getByText('demo-app').first()).toBeVisible({ timeout: 5000 })
    await page.locator('[data-project-card]').filter({ hasText: 'demo-app' }).getByRole('button', { name: 'Sessions' }).click()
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

  test('clicking Codex radio sends set_run_engine with engine codex', async ({ page }) => {
    await openFreshRun(page)
    const chip = page.locator('[data-testid="settings-chip"]')
    await chip.click()
    const engineGroup = page.getByRole('radiogroup', { name: /Engine/i })
    await expect(engineGroup).toBeVisible({ timeout: 3000 })
    // Click Codex (a different engine from the current Claude)
    await engineGroup.getByRole('radio', { name: /Codex/i }).click()
    // Check the sent command
    const sent = await page.evaluate(() =>
      (window as unknown as { __controllerFake?: { sent: Array<{ action: string; engine?: string }> } }).__controllerFake?.sent ?? []
    )
    const engineCmd = sent.find((c) => c.action === 'set_run_engine')
    expect(engineCmd).toBeTruthy()
    expect(engineCmd?.engine).toBe('codex')
  })

  async function openRunningRun(page: Page) {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=run-settings')
    await expect(page.getByRole('tablist')).toBeVisible({ timeout: 10000 })
    await page.getByRole('tab', { name: 'Project' }).click()
    await expect(page.getByText('demo-app').first()).toBeVisible({ timeout: 5000 })
    await page.locator('[data-project-card]').filter({ hasText: 'demo-app' }).getByRole('button', { name: 'Sessions' }).click()
    // Click the running session
    await expect(page.getByText('Active session').first()).toBeVisible({ timeout: 5000 })
    await page.getByText('Active session').first().click()
    await expect(page.locator('[data-testid="settings-chip"]')).toBeVisible({ timeout: 7000 })
  }

  test('running run: engine segment locked and handoff row visible', async ({ page }) => {
    await openRunningRun(page)
    const chip = page.locator('[data-testid="settings-chip"]')
    await chip.click()
    const engineGroup = page.getByRole('radiogroup', { name: /Engine/i })
    await expect(engineGroup).toBeVisible({ timeout: 3000 })
    // Segment buttons are disabled (run is not fetched)
    await expect(engineGroup.getByRole('radio', { name: /Claude/i })).toBeDisabled()
    await expect(engineGroup.getByRole('radio', { name: /Codex/i })).toBeDisabled()
    // Handoff row is visible (host has handoff feature)
    await expect(page.getByText(/Chuyển sang|Switch to/)).toBeVisible({ timeout: 3000 })
  })

  test('reset to defaults sends permission_mode="" and no spurious commands', async ({ page }) => {
    await openFreshRun(page)
    await page.locator('[data-testid="settings-chip"]').click()

    // Select a non-default permission mode (Auto)
    const permGroup = page.getByRole('radiogroup', { name: /Permission/i })
    await expect(permGroup).toBeVisible({ timeout: 3000 })
    await permGroup.getByRole('radio', { name: 'Auto', exact: true }).click()

    // Reset button should appear in the footer
    const resetBtn = page.getByRole('button', { name: /Reset|Về mặc định/i })
    await expect(resetBtn).toBeVisible({ timeout: 3000 })

    // Record how many commands were sent before reset
    const beforeCount = await page.evaluate(() =>
      ((window as unknown as { __controllerFake?: { sent: unknown[] } }).__controllerFake?.sent ?? []).length
    )

    await resetBtn.click()

    // Check only the commands sent AFTER the permission selection
    const sentAfter = await page.evaluate((before: number) =>
      ((window as unknown as { __controllerFake?: { sent: Array<{ action: string; permission_mode?: string; model?: string; engine?: string }> } }).__controllerFake?.sent ?? []).slice(before),
      beforeCount
    )

    // Should have exactly one command: set_run_meta with permission_mode: ''
    const metaCmd = sentAfter.find((c) => c.action === 'set_run_meta')
    expect(metaCmd).toBeTruthy()
    expect(metaCmd?.permission_mode).toBe('')

    // No spurious set_run_model_pin (no pin was set) or set_run_engine (engine matches default)
    expect(sentAfter.some((c) => c.action === 'set_run_model_pin')).toBe(false)
    expect(sentAfter.some((c) => c.action === 'set_run_engine')).toBe(false)
  })
})
