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

test('PR review button sends pr_review_start to the Host', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=inbox&layout=desktop#/pr-inbox')
  const pane = page.locator('[data-pane="left"] [data-pane-key="prInbox"]')
  await expect(pane).toBeVisible()
  // "Bump dependencies" is mapped with no existing run → shows the "AI Review" button
  await expect(pane.getByText('Bump dependencies')).toBeVisible()
  // Click by accessible label — more reliable than traversal selectors
  // Scoped to the card: the group header's "AI review all (N)" matches the title too.
  await pane.locator('[data-inbox-key$="acme/demo-app#7"]').getByTitle('AI Review', { exact: true }).click()
  // Poll until pr_review_start appears in the fake's sent log
  await page.waitForFunction(
    () => ((window as unknown as { __controllerFake?: { sent: { action: string }[] } }).__controllerFake?.sent ?? [])
      .some(c => c.action === 'pr_review_start'),
  )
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

test('mention AI check button sends mention_check_start to the Host', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=inbox&layout=desktop#/github-mentions')
  const pane = page.locator('[data-pane="left"] [data-pane-key="mentions"]')
  await expect(pane).toBeVisible()
  await expect(pane.getByText('Refactor auth module')).toBeVisible()
  // Click the AI check button on the mention card by its title (long tooltip text)
  await pane.getByTitle('Open an AI session on this issue / PR to work out what is being asked and how to answer').click()
  // Poll until mention_check_start appears in the fake's sent log
  await page.waitForFunction(
    () => ((window as unknown as { __controllerFake?: { sent: { action: string }[] } }).__controllerFake?.sent ?? [])
      .some(c => c.action === 'mention_check_start'),
  )
})
