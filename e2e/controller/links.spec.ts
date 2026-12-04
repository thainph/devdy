// Linked sessions and "+ New" in the web Slack / Notes / Todos panes at 1440px
// (host feature `linked_sessions`), as the desktop's windows do them: the
// header's Sessions menu lists, opens and unlinks the linked sessions; "New
// session from this …" opens an unstarted session in its project tab with the
// target's reference in the composer; "+ New" adds a thread by link or shows
// the create form for a note / todo. Uses the `listdetail` fixture.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const leftPane = (page: Page) => page.locator('[data-pane="left"]')
const slackPane = (page: Page) => page.locator('[data-pane-key="slack"]')
const todosPane = (page: Page) => page.locator('[data-pane-key="todos"]')
const notesPane = (page: Page) => page.locator('[data-pane-key="notes"]')

async function open(page: Page, hash: string, query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=listdetail&layout=desktop${query}${hash}`)
  await expect(page.locator('.ctl-desktop-shell')).toBeVisible()
}

const sentOf = (page: Page, action: string) =>
  page.evaluate((a) => (window.__controllerFake?.sent ?? []).filter((c) => c.action === a), action)

const sessionsButton = (pane: ReturnType<Page['locator']>) => pane.getByRole('button', { name: /^Sessions/ })
const visibleMenuItem = (page: Page, name: string | RegExp) =>
  page.getByRole('menuitem', { name }).locator('visible=true')

// ── Slack ─────────────────────────────────────────────────────────────────────

test('Slack: the Sessions menu lists the linked session and opens it in its project tab', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(pane.getByText('alice')).toBeVisible()
  expect(await sentOf(page, 'linked_runs_list')).toContainEqual(
    expect.objectContaining({ link_kind: 'slack', item_id: 'thread-1' }),
  )
  const button = sessionsButton(pane)
  await expect(button).toContainText('1')
  await button.click()
  await visibleMenuItem(page, /Investigate orders timeout/).click()
  await expect(page).toHaveURL(/#\/p\/proj-demo\/run\/run-alpha$/)
})

test('Slack: unlink removes the session from the menu and goes to the Host', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await sessionsButton(pane).click()
  await page.getByRole('button', { name: 'Unlink this session' }).locator('visible=true').click()
  await expect(visibleMenuItem(page, /Investigate orders timeout/)).toHaveCount(0)
  const [cmd] = await sentOf(page, 'linked_run_unlink')
  expect(cmd).toMatchObject({ link_kind: 'slack', item_id: 'thread-1', run_id: 'run-alpha' })
})

test('Slack: New session from this thread opens a draft session with the thread in its composer', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await sessionsButton(pane).click()
  await visibleMenuItem(page, 'New session from this thread').click()
  await expect(page).toHaveURL(/#\/p\/proj-demo\/run\/run-new$/)
  const [cmd] = await sentOf(page, 'slack_thread_start_session')
  expect(cmd).toMatchObject({ item_id: 'thread-1', project_id: 'proj-demo', draft: true })
  expect(cmd.client_msg_id).toBeTruthy()
  // The reference is in the composer, not sent.
  await expect(leftPane(page).locator('.run-composer textarea')).toHaveValue(
    '[Slack] Prod issue: orders API timeout (id: thread-1)',
  )
  expect(await sentOf(page, 'start_run')).toEqual([])
})

test('Slack: a thread without a project asks for one first', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: /Design review for the new dashboard/i }).click()
  // The fixture only details thread-1: answer for thread-2 (no project) here.
  await page.evaluate(() => {
    window.__controllerFake!.emit({
      kind: 'slack_thread_detail',
      thread: {
        id: 'thread-2', title: 'Design review for the new dashboard', title_custom: false, project_id: null,
        workspace: 'Acme', channel: 'design', fetch_status: 'ready', new_count: 0, reply_count: 0,
        updated_at: '2026-05-30T08:00:00Z', fetched_at: null, thread_url: null, last_reply_at: null, preview: 'x',
        messages: [], users: {}, channels: {}, self_user_id: null,
      },
    })
  })
  await sessionsButton(pane).click()
  await expect(visibleMenuItem(page, 'New session from this thread')).toBeDisabled()
  expect(await sentOf(page, 'slack_thread_start_session')).toEqual([])
})

test('Slack: + New adds a thread by link and opens it', async ({ page }) => {
  await open(page, '#/slack')
  const pane = slackPane(page)
  await pane.getByRole('button', { name: 'New', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByRole('button', { name: 'Add' })).toBeDisabled()
  await dialog.getByRole('textbox').fill('https://acme.slack.com/archives/C0123ABCDE/p1748679600000009')
  await dialog.getByRole('button', { name: 'Add' }).click()
  await expect(dialog).toHaveCount(0)
  const [cmd] = await sentOf(page, 'slack_thread_add')
  expect(cmd).toMatchObject({ text: 'https://acme.slack.com/archives/C0123ABCDE/p1748679600000009' })
  expect(cmd.client_msg_id).toBeTruthy()
  await expect(pane.getByRole('heading', { name: 'Billing question from ACME' })).toBeVisible()
})

test('Slack: a refused add shows the reason in the dialog', async ({ page }) => {
  await open(page, '#/slack')
  await page.evaluate(() => {
    window.__controllerFake!.refuse.slack_thread_add = 'thread_not_found'
  })
  await slackPane(page).getByRole('button', { name: 'New', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('textbox').fill('https://acme.slack.com/archives/C0123ABCDE/p1748679600000009')
  await dialog.getByRole('button', { name: 'Add' }).click()
  await expect(dialog.getByText(/Thread not found/)).toBeVisible()
  await expect(dialog).toBeVisible()
})

// ── Todos ─────────────────────────────────────────────────────────────────────

test('Todos: Sessions menu, and New session from this todo', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await pane.getByText('Review the API design doc').click()
  await expect(sessionsButton(pane)).toContainText('1')
  await sessionsButton(pane).click()
  await expect(visibleMenuItem(page, /Review API design/)).toBeVisible()
  await visibleMenuItem(page, 'New session from this todo').click()
  await expect(page).toHaveURL(/#\/p\/proj-demo\/run\/run-new$/)
  const [cmd] = await sentOf(page, 'item_start_session')
  expect(cmd).toMatchObject({ link_kind: 'todo', item_id: 'todo-1', project_id: 'proj-demo' })
  await expect(leftPane(page).locator('.run-composer textarea')).toHaveValue('[Todo] (id: todo-1)')
})

test('Todos: + New creates a todo with its project and opens it', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await pane.getByRole('button', { name: 'New', exact: true }).click()
  const title = pane.getByRole('textbox', { name: 'What needs doing?' })
  await title.fill('Write the release notes')
  // The draft row shows what is being typed.
  await expect(pane.getByText('Draft')).toBeVisible()
  await pane.getByRole('button', { name: 'Add todo' }).click()
  const [cmd] = await sentOf(page, 'todo_add')
  expect(cmd).toMatchObject({ text: 'Write the release notes' })
  expect(cmd.client_msg_id).toBeTruthy()
  await expect(pane.getByRole('heading', { name: 'Write the release notes' })).toBeVisible()
})

// ── Notes ─────────────────────────────────────────────────────────────────────

test('Notes: New session from this note uses the note title', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await pane.getByText('Architecture decisions').click()
  await expect(sessionsButton(pane)).toContainText('0')
  await sessionsButton(pane).click()
  await visibleMenuItem(page, 'New session from this note').click()
  await expect(page).toHaveURL(/#\/p\/proj-demo\/run\/run-new$/)
  const [cmd] = await sentOf(page, 'item_start_session')
  expect(cmd).toMatchObject({ link_kind: 'note', item_id: 'note-1', project_id: 'proj-demo' })
  await expect(leftPane(page).locator('.run-composer textarea')).toHaveValue(
    '[Note] Architecture decisions (id: note-1)',
  )
})

test('Notes: + New saves a note and opens it', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await pane.getByRole('button', { name: 'New', exact: true }).click()
  await pane.getByRole('textbox', { name: 'Note title' }).fill('Retro ideas')
  await pane.getByRole('textbox', { name: /^Write…/ }).fill('Keep the demo short.')
  await page.keyboard.press('ControlOrMeta+Enter')
  const [cmd] = await sentOf(page, 'note_add')
  expect(cmd).toMatchObject({ title: 'Retro ideas', content: 'Keep the demo short.' })
  expect(cmd.client_msg_id).toBeTruthy()
  await expect(pane.locator('.markdown-output').filter({ hasText: 'Keep the demo short.' })).toBeVisible()
})

// ── Older Host ────────────────────────────────────────────────────────────────

test('Without linked_sessions the Sessions menu is hidden', async ({ page }) => {
  await open(page, '#/slack', '&dropFeatures=linked_sessions')
  const slack = slackPane(page)
  await slack.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(slack.getByText('alice')).toBeVisible()
  await expect(sessionsButton(slack)).toHaveCount(0)
  expect(await sentOf(page, 'linked_runs_list')).toEqual([])
})

// ── Follow-ups ────────────────────────────────────────────────────────────────

test('A run list change re-reads the open target’s linked sessions', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await pane.getByText('Review the API design doc').click()
  await expect(sessionsButton(pane)).toContainText('1')
  const before = (await sentOf(page, 'linked_runs_list')).length
  await page.evaluate(() => {
    window.__controllerFake!.emit({ kind: 'run_list', runs: [] })
  })
  await expect
    .poll(async () => (await sentOf(page, 'linked_runs_list')).slice(before))
    .toEqual([expect.objectContaining({ link_kind: 'todo', item_id: 'todo-1' })])
})

test('Todos: a failed add retried as is keeps its id; an edited draft gets a new one', async ({ page }) => {
  await open(page, '#/todos')
  await page.evaluate(() => {
    window.__controllerFake!.refuse.todo_add = 'rate_limited'
  })
  const pane = todosPane(page)
  await pane.getByRole('button', { name: 'New', exact: true }).click()
  const title = pane.getByRole('textbox', { name: 'What needs doing?' })
  await title.fill('Write the release notes')
  const add = pane.getByRole('button', { name: 'Add todo' })
  await add.click()
  await expect.poll(async () => (await sentOf(page, 'todo_add')).length).toBe(1)
  await expect(add).toBeEnabled()
  await add.click()
  await expect.poll(async () => (await sentOf(page, 'todo_add')).length).toBe(2)
  await expect(add).toBeEnabled()
  await title.fill('Write the release notes for 2.0')
  await add.click()
  await expect.poll(async () => (await sentOf(page, 'todo_add')).length).toBe(3)
  const [a, b, c] = await sentOf(page, 'todo_add')
  expect(b.client_msg_id).toBe(a.client_msg_id)
  expect(c.client_msg_id).not.toBe(a.client_msg_id)
})
