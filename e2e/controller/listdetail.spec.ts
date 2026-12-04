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
  // The full note (note_get), not the list's preview
  await expect(pane.locator('.markdown-output').filter({ hasText: /reduces DB load/ })).toBeVisible()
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
  await expect(pane.locator('.markdown-output').filter({ hasText: /reduces DB load/ })).toBeVisible()
  await expect(leftPane(page)).toHaveScreenshot('notes-pane-1440.png')
})

// ── Review fixes ──────────────────────────────────────────────────────────────

const sentOf = (page: Page, action: string) =>
  page.evaluate((a) => (window.__controllerFake?.sent ?? []).filter((c) => c.action === a), action)

test('Notes pane: a note still showing its preview cannot be edited or renamed', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  // The fixture's note_get only ever answers note-1: note-2 stays a preview.
  await pane.getByText('Meeting notes 2026-05-31').click()
  await expect(pane.locator('.markdown-output').filter({ hasText: 'Sprint planning summary' })).toBeVisible()
  await pane.getByRole('button', { name: 'Edit', exact: true }).click()
  await expect(pane.locator('textarea')).toHaveCount(0)
  await pane.getByRole('heading', { name: 'Meeting notes 2026-05-31' }).click()
  await expect(pane.locator('input')).toHaveCount(1) // only the sidebar search
  expect(await sentOf(page, 'note_update')).toEqual([])
})

test('Notes pane: editing a loaded note saves its full text, never the preview', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await pane.getByText('Architecture decisions').click()
  await expect(pane.locator('.markdown-output').filter({ hasText: /reduces DB load/ })).toBeVisible()
  await pane.getByRole('button', { name: 'Edit', exact: true }).click()
  const body = pane.locator('textarea').last()
  await expect(body).toHaveValue(/This reduces DB load significantly\./)
  await body.press('End')
  await body.pressSequentially(' Updated.')
  await pane.getByRole('button', { name: 'Save', exact: true }).click()
  await expect.poll(() => sentOf(page, 'note_update')).toHaveLength(1)
  const [cmd] = await sentOf(page, 'note_update')
  expect(cmd.item_id).toBe('note-1')
  expect(cmd.patch).toEqual({
    content: 'We decided to use a layered cache for the API responses.\n\nThis reduces DB load significantly. Updated.',
  })
})

test('Todos pane: due date and project save through todo_update', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await pane.getByText('Review the API design doc').click()
  await pane.getByRole('button', { name: 'Clear the deadline' }).click()
  await expect.poll(() => sentOf(page, 'todo_update')).toHaveLength(1)
  const [cmd] = await sentOf(page, 'todo_update')
  expect(cmd).toMatchObject({ item_id: 'todo-1', patch: { due_date: null } })
  expect(Object.keys(cmd.patch)).toEqual(['due_date'])
})

test('List panes: unsupported actions are absent, not dead buttons', async ({ page }) => {
  await open(page, '#/slack')
  const slack = slackPane(page)
  await slack.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(slack.getByText('alice')).toBeVisible()
  await expect(slack.getByRole('button', { name: 'New', exact: true })).toHaveCount(0)
  await expect(slack.getByRole('button', { name: /Sessions/ })).toHaveCount(0)
  await expect(slack.getByText(/sessionLink\./)).toHaveCount(0)
  await slack.getByRole('button', { name: 'More actions' }).click()
  await expect(page.getByRole('menuitem', { name: /Re-translate/ })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Copy ID' })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Delete' })).toHaveCount(0)
  await page.keyboard.press('Escape')

  await page.goto('/controller.html?fixture=listdetail&layout=desktop#/todos')
  const todos = todosPane(page)
  await todos.getByText('Review the API design doc').click()
  await expect(todos.getByRole('button', { name: 'New', exact: true })).toHaveCount(0)
  await expect(todos.getByRole('button', { name: /Sessions/ })).toHaveCount(0)
  await todos.getByRole('button', { name: 'More actions' }).click()
  // The Slack tab stays mounted (hidden) behind this one: only the open menu counts.
  await expect(page.getByRole('menuitem', { name: 'Copy ID' }).locator('visible=true')).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Delete' })).toHaveCount(0)
})

test('Slack pane: rename and project go to the Host', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await pane.getByRole('heading', { name: 'Prod issue: orders API timeout' }).click()
  const input = pane.getByPlaceholder('Thread title…')
  await input.fill('Orders outage')
  await input.press('Enter')
  await expect.poll(() => sentOf(page, 'slack_thread_rename')).toHaveLength(1)
  expect((await sentOf(page, 'slack_thread_rename'))[0]).toMatchObject({ item_id: 'thread-1', title: 'Orders outage' })
})

test('List panes: groups and filters name projects, not ids', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await expect(pane.getByText('demo-app').first()).toBeVisible()
  await expect(pane.getByText('proj-demo')).toHaveCount(0)
})

test('Items pane: switching Todos → Notes shows the other kind', async ({ page }) => {
  await open(page, '#/todos')
  await expect(todosPane(page).getByText('Review the API design doc')).toBeVisible()
  await page.evaluate(() => { window.location.hash = '#/notes' })
  await expect(notesPane(page).getByText('Architecture decisions')).toBeVisible()
  await expect(todosPane(page)).toHaveCount(0)
})

test('Slack pane: a refused reply shows the reason and keeps the draft', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  const box = pane.locator('textarea')
  await box.fill('On it')
  await box.press('ControlOrMeta+Enter')
  await expect(page.getByText(/Could not post the reply: .*No Slack token/)).toBeVisible()
  await expect(page.getByText(/unknownError/)).toHaveCount(0)
  await expect(box).toHaveValue('On it')
})

test('Slack pane: a reconnect re-reads the open thread', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(pane.getByText('alice')).toBeVisible()
  const before = (await sentOf(page, 'slack_thread_get')).length
  await page.evaluate(() => window.__controllerFake?.reconnect())
  await expect.poll(async () => (await sentOf(page, 'slack_thread_get')).length).toBe(before + 1)
  expect((await sentOf(page, 'slack_thread_get')).at(-1)).toMatchObject({ item_id: 'thread-1' })
  await expect(pane.getByText('alice')).toBeVisible()
})
