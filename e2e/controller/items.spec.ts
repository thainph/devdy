// Notes / Todos panes at 1440px behaving like the desktop's ItemListWindow:
// delete (item and folder), the unsaved-edit guard, lateness (badge, filter,
// chips), linked counts, full-body note search, relative links, ⌥⌘N and the
// palette's "New todo / note", the "From session" chip, the busy-move error,
// remembered view, refresh on return. Uses the `items` fixture.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const todosPane = (page: Page) => page.locator('[data-pane-key="todos"]')
const notesPane = (page: Page) => page.locator('[data-pane-key="notes"]')
const confirmDialog = (page: Page) => page.getByRole('dialog')

async function open(page: Page, hash: string, query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=items&layout=desktop${query}${hash}`)
  await expect(page.locator('.ctl-desktop-shell')).toBeVisible()
}

/** ⌘ on a Mac, else Ctrl — as the web keymap reads the platform. */
async function mod(page: Page): Promise<'Meta' | 'Control'> {
  const mac = await page.evaluate(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
    return /mac|iphone|ipad|ipod/i.test(nav.userAgentData?.platform || navigator.platform || navigator.userAgent)
  })
  return mac ? 'Meta' : 'Control'
}

type Sent = { action: string; item_id?: string; run_id?: string; project_id?: string; path?: string; request_id?: string; patch?: unknown }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake: { sent: Sent[] } }).__controllerFake.sent)
}
async function sentOf(page: Page, action: string): Promise<Sent[]> {
  return (await sent(page)).filter((c) => c.action === action)
}

/** A list row: its button's name starts with the title (chips follow). */
const row = (pane: ReturnType<Page['locator']>, title: string) =>
  pane.getByRole('button', { name: new RegExp(`^${title.replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}\\b`) })

// ── Todos: lateness ─────────────────────────────────────────────────────────

test('Todos: "N late" badge, late chips, group late count and the status filter', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await expect(row(pane, 'Fix the login timeout')).toBeVisible()
  // Two todos are past their deadline; one is due at 09:00 today (now 10:00 UTC).
  const badge = pane.getByRole('button', { name: '3 late' })
  await expect(badge).toBeVisible()
  await expect(pane.getByText('3d late')).toBeVisible()
  await expect(pane.getByText('1d late')).toBeVisible()
  // The linked-session count is wired.
  await expect(pane.getByTitle('Linked to 2 sessions')).toBeVisible()

  // The badge toggles the overdue filter.
  await badge.click()
  await expect(row(pane, 'Tidy the README')).toHaveCount(0)
  await expect(row(pane, 'Wait for design sign-off')).toHaveCount(0)
  await expect(row(pane, 'Answer the vendor email')).toBeVisible()
  await badge.click()

  // The status menu offers Waiting (the Host's status) with its count.
  await pane.getByRole('button', { name: 'Filter & sort' }).click()
  const waiting = page.getByRole('menuitemradio', { name: /Waiting/ }).or(page.getByRole('menuitem', { name: /Waiting/ }))
  await expect(waiting).toContainText('1')
  await waiting.click()
  await expect(row(pane, 'Wait for design sign-off')).toBeVisible()
  await expect(row(pane, 'Fix the login timeout')).toHaveCount(0)
})

// ── Todos: delete ───────────────────────────────────────────────────────────

test('Todos: ⋯ → Delete asks, deletes and selects the next row', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await row(pane, 'Tidy the README').click()
  await pane.getByRole('button', { name: 'More actions' }).click()
  await page.getByRole('menuitem', { name: 'Delete' }).click()
  await expect(confirmDialog(page)).toContainText('Remove this task?')
  await confirmDialog(page).getByRole('button', { name: 'Delete' }).click()
  await expect.poll(async () => (await sentOf(page, 'todo_delete')).map((c) => c.item_id)).toEqual(['todo-free'])
})

test('Todos: a folder trash deletes the todos it shows', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await expect(row(pane, 'Answer the vendor email')).toBeVisible()
  const header = pane.locator('.group\\/folder', { hasText: 'No project' })
  await header.hover()
  await header.getByRole('button', { name: 'Delete folder' }).click()
  await expect(confirmDialog(page)).toContainText('No project')
  await confirmDialog(page).getByRole('button', { name: 'Delete' }).click()
  await expect.poll(async () => (await sentOf(page, 'todo_delete')).map((c) => c.item_id)).toEqual(['todo-late2'])
  await expect(page.getByText('Deleted 1 item')).toBeVisible()
})

// ── Todos: unsaved edits ────────────────────────────────────────────────────

test('Todos: leaving unsaved edits asks first (another row, Esc)', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await row(pane, 'Tidy the README').click()
  await pane.getByRole('button', { name: 'Edit' }).click()
  const field = pane.getByPlaceholder('What needs doing? (Markdown & checklists supported)')
  await field.fill('Tidy the README and the docs')

  // Another row: the confirm; cancelling keeps the draft.
  await row(pane, 'Prepare the demo').click()
  await expect(confirmDialog(page)).toContainText('drop the unsaved changes')
  await confirmDialog(page).getByRole('button', { name: 'Cancel' }).click()
  await expect(field).toHaveValue('Tidy the README and the docs')

  // Esc in the field asks too.
  await field.press('Escape')
  await expect(confirmDialog(page)).toBeVisible()
  await confirmDialog(page).getByRole('button', { name: 'Discard' }).click()
  await expect(field).toHaveCount(0)
})

test('Todos: a todo being worked on cannot move project (busy text)', async ({ page }) => {
  await open(page, '#/todos')
  await page.evaluate(() => {
    ;(window as unknown as { __controllerFake: { refuse: Record<string, string> } }).__controllerFake.refuse.todo_update =
      'run_active'
  })
  const pane = todosPane(page)
  await row(pane, 'Tidy the README').click()
  await pane.getByRole('button', { name: 'demo-app', exact: true }).click()
  await page.getByRole('option', { name: /No project/ }).click()
  await expect(page.getByText(/being worked on by a session/)).toBeVisible()
})

// ── New todo / note from anywhere ───────────────────────────────────────────

test('⌥⌘N opens the new-todo form, captured from the session on screen', async ({ page }) => {
  await open(page, '#/p/proj-demo/run/run-alpha')
  await expect(page.locator('[data-pane-key="todos"]')).toHaveCount(0)
  await page.keyboard.press(`${await mod(page)}+Alt+KeyN`)
  const pane = todosPane(page)
  await expect(pane.getByPlaceholder('What needs doing?')).toBeVisible()
  await expect(pane.getByText('From session: Add pagination to the orders API')).toBeVisible()
  await pane.getByPlaceholder('What needs doing?').fill('Follow up on pagination')
  await pane.getByRole('button', { name: /Add todo/ }).click()
  await expect.poll(async () => (await sentOf(page, 'todo_add'))[0]?.run_id).toBe('run-alpha')
})

test('The palette has "New todo" and "New note"', async ({ page }) => {
  await open(page, '#/todos')
  await page.keyboard.press(`${await mod(page)}+KeyK`)
  await page.getByRole('combobox').fill('New note')
  await page.getByRole('option', { name: /New note/ }).click()
  await expect(notesPane(page).getByPlaceholder('Note title')).toBeVisible()
})

// ── Notes ───────────────────────────────────────────────────────────────────

test('Notes: the search also matches the full body (note_search)', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await expect(row(pane, 'Architecture decisions')).toBeVisible()
  await pane.getByRole('textbox', { name: 'Search notes…' }).fill('zebra')
  await expect.poll(async () => (await sentOf(page, 'note_search')).at(-1)?.query).toBe('zebra')
  await expect(pane.getByRole('button', { name: /Meeting notes 2026-05-31/ })).toBeVisible()
  await expect(row(pane, 'Architecture decisions')).toHaveCount(0)
})

test('Notes: ⋯ → Delete asks and deletes', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await row(pane, 'Loose idea').click()
  await expect(pane.getByText('Something for later.')).toBeVisible()
  await pane.getByRole('button', { name: 'More actions' }).click()
  await page.getByRole('menuitem', { name: 'Delete' }).click()
  await expect(confirmDialog(page)).toContainText('Remove this note?')
  await confirmDialog(page).getByRole('button', { name: 'Delete' }).click()
  await expect.poll(async () => (await sentOf(page, 'note_delete')).map((c) => c.item_id)).toEqual(['note-3'])
})

test('Notes: linked count on rows and the "Linked" filter', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await expect(pane.getByTitle('Linked to 1 session')).toBeVisible()
  await pane.getByRole('button', { name: 'Filter & sort' }).click()
  await page.getByRole('menuitemradio', { name: /Linked to a session/ }).or(page.getByRole('menuitem', { name: /Linked to a session/ })).click()
  await expect(row(pane, 'Architecture decisions')).toBeVisible()
  await expect(row(pane, 'Loose idea')).toHaveCount(0)
})

test('Notes: a relative link opens the project file in the viewer', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await row(pane, 'Architecture decisions').click()
  await pane.getByRole('link', { name: 'the spec' }).click()
  await expect.poll(async () => (await sentOf(page, 'read_project_file')).length).toBe(1)
  const req = (await sentOf(page, 'read_project_file'))[0]
  expect(req.project_id).toBe('proj-demo')
  expect(req.run_id).toBeUndefined()
  expect(req.path).toBe('docs/spec.md')
  await page.evaluate((id) => {
    ;(window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit({
      kind: 'project_file',
      run_id: '',
      project_id: 'proj-demo',
      request_id: id,
      path: 'docs/spec.md',
      rel_path: 'docs/spec.md',
      size: 20,
      file_kind: 'text',
      content: '# Cache spec\nlayered',
      truncated: false,
    })
  }, req.request_id)
  await expect(page.locator('[data-pane-key="file"]')).toContainText('# Cache spec')
})

test('Notes: back on the tab re-reads the list; the sort is remembered', async ({ page }) => {
  await open(page, '#/notes')
  const pane = notesPane(page)
  await expect(row(pane, 'Architecture decisions')).toBeVisible()
  const before = (await sentOf(page, 'note_list')).length
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await expect.poll(async () => (await sentOf(page, 'note_list')).length).toBeGreaterThan(before)

  await pane.getByRole('button', { name: 'Filter & sort' }).click()
  await page.getByRole('menuitemradio', { name: /Title/ }).or(page.getByRole('menuitem', { name: /Title/ })).first().click()
  await expect
    .poll(() => page.evaluate(() => JSON.parse(localStorage.getItem('items.note.view') ?? 'null')?.sort))
    .toBe('title')
})

// ── AI (host feature focus_ai) ──────────────────────────────────────────────

test('Todos: 🚀 Start with AI starts a session on the todo and opens it', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await row(pane, 'Tidy the README').click()
  await pane.getByRole('button', { name: 'Start with AI' }).click()
  await expect.poll(async () => (await sentOf(page, 'todo_start_ai'))[0]?.item_id).toBe('todo-free')
  const [cmd] = await sentOf(page, 'todo_start_ai')
  expect((cmd as { client_msg_id?: string }).client_msg_id, 'a re-send starts it once').toBeTruthy()
  await expect(page.getByText('Session started')).toBeVisible()
  await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
})

test('Todos: Start with AI on a todo without a project asks for one, files it there, then starts', async ({ page }) => {
  await open(page, '#/todos')
  const pane = todosPane(page)
  await row(pane, 'Answer the vendor email').click()
  await pane.getByRole('button', { name: 'Start with AI' }).click()
  const dlg = page.getByRole('dialog', { name: 'Pick a project' })
  await expect(dlg).toBeVisible()
  const start = dlg.getByRole('button', { name: 'Start with AI' })
  await expect(start).toBeDisabled()
  expect(await sentOf(page, 'todo_start_ai')).toHaveLength(0)

  // Cancel starts nothing.
  await dlg.getByRole('button', { name: 'Cancel' }).click()
  await expect(dlg).toHaveCount(0)
  await pane.getByRole('button', { name: 'Start with AI' }).click()

  await dlg.getByRole('button', { name: 'No project' }).click()
  await page.getByRole('option', { name: 'demo-app' }).click()
  await start.click()
  await expect(dlg).toHaveCount(0)
  await expect.poll(async () => (await sentOf(page, 'todo_start_ai'))[0]?.item_id).toBe('todo-late2')
  const actions = (await sent(page)).map((c) => c.action).filter((a) => a === 'todo_update' || a === 'todo_start_ai')
  expect(actions, 'filed under the project first').toEqual(['todo_update', 'todo_start_ai'])
  const [move] = await sentOf(page, 'todo_update')
  expect(move).toMatchObject({ item_id: 'todo-late2', patch: { project_id: 'proj-demo' } })
  await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
})

test('Todos: a Host "project_required" answer opens the project picker too', async ({ page }) => {
  await open(page, '#/todos')
  await page.evaluate(() => {
    ;(window as unknown as { __controllerFake: { refuse: Record<string, string> } }).__controllerFake.refuse.todo_start_ai =
      'project_required'
  })
  const pane = todosPane(page)
  await row(pane, 'Tidy the README').click()
  await pane.getByRole('button', { name: 'Start with AI' }).click()
  await expect(page.getByRole('dialog', { name: 'Pick a project' })).toBeVisible()
  await expect(page.getByText('Pick a project for this todo first.')).toHaveCount(0)
})

test('Todos: Start with AI is hidden on an older Host', async ({ page }) => {
  await open(page, '#/todos', '&dropFeatures=focus_ai')
  const pane = todosPane(page)
  await row(pane, 'Tidy the README').click()
  await expect(pane.getByRole('button', { name: 'Edit' })).toBeVisible()
  await expect(pane.getByRole('button', { name: 'Start with AI' })).toHaveCount(0)
})

test('"+ Todo": ✨ Suggest fills the form from the Host AI', async ({ page }) => {
  await open(page, '#/pr-inbox')
  const pr = page.locator('[data-pane="left"] [data-pane-key="prInbox"]')
  await pr.getByText('Bump dependencies').click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'New todo' }).click()
  const dlg = page.getByRole('dialog', { name: 'New todo' })
  await dlg.getByRole('button', { name: 'Suggest' }).click()
  await expect.poll(async () => (await sentOf(page, 'focus_ai_suggest')).length).toBe(1)
  const [req] = await sentOf(page, 'focus_ai_suggest')
  expect((req as { source_url?: string }).source_url).toBe('https://example.test/acme/demo-app/pull/7')
  await expect(dlg.getByText('Suggesting…')).toBeVisible()
  await page.evaluate((id) => {
    ;(window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit({
      kind: 'focus_ai_result',
      request_id: id,
      ai_kind: 'suggest',
      ok: true,
      result: {
        title: 'Bump deps',
        due_date: null,
        due_time: null,
        due_evidence: null,
        priority: 1,
        estimate_min: 30,
        reason: 'security fix',
      },
    })
  }, req.request_id)
  await expect(page.getByText('Suggestion filled in: security fix')).toBeVisible()
  await expect(dlg.getByText('Suggesting…')).toHaveCount(0)
})
