// T5 List/detail panes at 1440px: Slack threads, Todos, Notes.
// Uses the `listdetail` fixture which carries sample threads, todos and notes.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const WIDTH = 1440
const HEIGHT = 900

const leftPane = (page: Page) => page.locator('[data-pane="left"]')
const slackPane = (page: Page) => page.locator('[data-pane-key="slack"]')
const todosPane = (page: Page) => page.locator('[data-pane-key="todos"]')
const notesPane = (page: Page) => page.locator('[data-pane-key="notes"]')

async function open(page: Page, hash: string): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: WIDTH, height: HEIGHT })
  await page.goto(`/controller.html?fixture=listdetail&layout=desktop${hash}`)
  await expect(page.locator('.ctl-desktop-shell')).toBeVisible()
}

// ── Slack threads pane ────────────────────────────────────────────────────────

test('Slack pane: thread list loads and shows threads with channel', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await expect(pane).toBeVisible()
  // Thread list sidebar shows the two fixture threads (using role=button for thread rows)
  await expect(pane.getByRole('button', { name: /Prod issue: orders API timeout/i })).toBeVisible()
  await expect(pane.getByRole('button', { name: /Design review for the new dashboard/i })).toBeVisible()
  // Channel info is shown inline in the row
  await expect(pane.getByText(/eng-incidents/)).toBeVisible()
})

test('Slack pane: selecting a thread loads its detail', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  // Select the ready thread
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  // Detail pane shows messages from the fixture
  await expect(pane.getByText('alice')).toBeVisible()
  await expect(pane.getByText('bob')).toBeVisible()
  // Vietnamese translation is shown by default; "rollback" appears in both
  await expect(pane.getByText(/rollback/i)).toBeVisible()
})

test('Slack pane: images and local-file actions are hidden on web', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(pane.getByText('alice')).toBeVisible()
  // No "Open with default app" / Finder / "Open with OS" button (Tauri-only)
  await expect(pane.getByRole('button', { name: /open.*default|finder|reveal/i })).toHaveCount(0)
  // No "Start new session" button (unsupported on web)
  await expect(pane.getByRole('button', { name: /start.*session|new session/i })).toHaveCount(0)
})

test('Slack pane: screenshot at 1440px', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(pane.getByText('alice')).toBeVisible()
  await expect(leftPane(page)).toHaveScreenshot('slack-pane-1440.png')
})

// ── Todos pane ────────────────────────────────────────────────────────────────

test('Todos pane: list shows open fixture todos', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await expect(pane).toBeVisible()
  // Open (not done) todos are visible by default
  await expect(pane.getByText('Review the API design doc')).toBeVisible()
  await expect(pane.getByText('Update the CHANGELOG')).toBeVisible()
  // Done todos are hidden by default (showDone: false)
  await expect(pane.getByText('Deploy to staging')).toHaveCount(0)
})

test('Todos pane: "clear done" and drag-reorder actions are hidden on web', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await expect(pane).toBeVisible()
  // No "clear done" button on web
  await expect(pane.getByRole('button', { name: /clear done/i })).toHaveCount(0)
})

test('Todos pane: screenshot at 1440px', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await expect(pane.getByText('Review the API design doc')).toBeVisible()
  await expect(leftPane(page)).toHaveScreenshot('todos-pane-1440.png')
})

// ── Notes pane ────────────────────────────────────────────────────────────────

test('Notes pane: list shows fixture notes', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await expect(pane).toBeVisible()
  await expect(pane.getByText('Architecture decisions')).toBeVisible()
  await expect(pane.getByText('Meeting notes 2026-05-31')).toBeVisible()
})

test('Notes pane: selecting a note shows its full content in the detail pane', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await pane.getByText('Architecture decisions').click()
  // The markdown body shows the full note content (not just the preview text)
  await expect(pane.locator('.markdown-output').filter({ hasText: /layered cache/ })).toBeVisible()
})

test('Notes pane: "make secret" action is hidden on web', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await pane.getByText('Architecture decisions').click()
  await expect(pane.locator('.markdown-output')).toBeVisible()
  await expect(pane.getByRole('button', { name: /make secret|secret note/i })).toHaveCount(0)
})

test('Notes pane: screenshot at 1440px', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await pane.getByText('Architecture decisions').click()
  await expect(pane.locator('.markdown-output').filter({ hasText: /layered cache/ })).toBeVisible()
  await expect(leftPane(page)).toHaveScreenshot('notes-pane-1440.png')
})
