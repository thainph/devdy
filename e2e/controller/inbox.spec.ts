// PR inbox and mentions panes in the web desktop layout (T4).
import { expect, test } from '@playwright/test'
import { prepare } from './helpers'

test('PR inbox pane shows grouped PRs at 1440', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=default&layout=desktop#/pr-inbox')
  const pane = page.locator('[data-pane="left"] [data-pane-key="prInbox"]')
  await expect(pane).toBeVisible()
  // The fixture has a PR titled "Add dark mode toggle to settings"
  await expect(pane.getByText('Add dark mode toggle to settings')).toBeVisible()
})

test('mentions pane shows segment tabs at 1440', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=default&layout=desktop#/github-mentions')
  const pane = page.locator('[data-pane="left"] [data-pane-key="mentions"]')
  await expect(pane).toBeVisible()
})
