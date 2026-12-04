// PR inbox and mentions panes in the web desktop layout (T4).
// Uses the T4-only "inbox" fixture (e2e/controller/fixtures/inbox.json) which
// carries G12 PR fields (review_decision, ci_state, requested_reviewers …) and
// G14 mention fields (category, summary, unread …) without touching the shared
// "default" fixture used by the phone baseline guard.
import { expect, test } from '@playwright/test'
import { prepare } from './helpers'

test('PR inbox pane shows grouped PRs at 1440', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=inbox&layout=desktop#/pr-inbox')
  const pane = page.locator('[data-pane="left"] [data-pane-key="prInbox"]')
  await expect(pane).toBeVisible()
  // The fixture has a PR titled "Add dark mode toggle to settings"
  await expect(pane.getByText('Add dark mode toggle to settings')).toBeVisible()
})

test('mentions pane shows reply mention with AI summary at 1440', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=inbox&layout=desktop#/github-mentions')
  const pane = page.locator('[data-pane="left"] [data-pane-key="mentions"]')
  await expect(pane).toBeVisible()
  // The inbox fixture has one reply mention with an AI summary
  await expect(pane.getByText('Refactor auth module')).toBeVisible()
  await expect(pane.getByText('Reviewer asks for feedback on auth changes.')).toBeVisible()
})
