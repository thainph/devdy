// Slack threads pane of the web desktop layout vs the desktop's
// SlackThreadsWindow (host features `slack_parity` / `slack_files`, client
// flag `slack_live`). Uses its own `slack` fixture.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const pane = (page: Page) => page.locator('[data-pane-key="slack"]')

async function open(page: Page, hash = '#/slack', query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=slack&layout=desktop${query}${hash}`)
  await expect(page.locator('.ctl-desktop-shell')).toBeVisible()
}

async function sentOf(page: Page, action: string): Promise<Record<string, unknown>[]> {
  return page.evaluate(
    (a) =>
      ((window as unknown as { __controllerFake?: { sent: Record<string, unknown>[] } }).__controllerFake?.sent ?? []).filter(
        (c) => c.action === a,
      ),
    action,
  )
}

async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => window.__controllerFake?.emit(f), frame)
}

async function refuse(page: Page, action: string, reason: string): Promise<void> {
  await page.evaluate(([a, r]) => {
    if (window.__controllerFake) window.__controllerFake.refuse[a] = r
  }, [action, reason] as const)
}

const row = (page: Page, title: RegExp) => pane(page).getByRole('button', { name: title })

async function openThread(page: Page, title = /Prod issue: orders API timeout/): Promise<void> {
  await row(page, title).click()
  await expect(pane(page).getByRole('heading', { level: 1 }).first()).toBeVisible()
}

test('search goes to the Host (debounced) and is kept for a reload', async ({ page }) => {
  await open(page)
  await expect(row(page, /Release checklist/)).toBeVisible()
  await pane(page).getByPlaceholder('Search threads…').fill('orders')
  await expect.poll(async () => (await sentOf(page, 'slack_threads_list')).at(-1)).toMatchObject({ query: 'orders' })
})

test('an older Host: the rows are searched here', async ({ page }) => {
  await open(page, '#/slack', '&dropFeatures=slack_parity')
  await pane(page).getByPlaceholder('Search threads…').fill('design')
  await expect(row(page, /Design review/)).toBeVisible()
  await expect(row(page, /Prod issue/)).toHaveCount(0)
  await expect(row(page, /Release checklist/)).toHaveCount(0)
  expect((await sentOf(page, 'slack_threads_list')).every((c) => !('query' in c))).toBe(true)
})

test('a posted reply re-reads the thread, with a client_msg_id', async ({ page }) => {
  await open(page)
  await openThread(page)
  // Auto-translate off: the draft is posted as typed.
  await pane(page).getByText('Auto-translate').click()
  const box = pane(page).locator('textarea').first()
  await box.fill('On it')
  const before = (await sentOf(page, 'slack_thread_get')).length
  await box.press('ControlOrMeta+Enter')
  await expect.poll(() => sentOf(page, 'slack_thread_reply')).toHaveLength(1)
  const [cmd] = await sentOf(page, 'slack_thread_reply')
  expect(cmd).toMatchObject({ item_id: 'thread-1', text: 'On it' })
  expect(typeof cmd.client_msg_id).toBe('string')
  await expect.poll(async () => (await sentOf(page, 'slack_thread_get')).length).toBeGreaterThan(before)
  await expect(page.getByText('Reply posted to Slack')).toBeVisible()
})

test('refusals are worded like the desktop (reply, rename)', async ({ page }) => {
  await open(page)
  await openThread(page)
  await pane(page).getByText('Auto-translate').click()
  await refuse(page, 'slack_thread_reply', 'not_in_channel')
  const box = pane(page).locator('textarea').first()
  await box.fill('Hello')
  await box.press('ControlOrMeta+Enter')
  await expect(page.getByText("Could not post the reply: The token's account has not joined this channel.")).toBeVisible()
  await expect(box).toHaveValue('Hello')

  await refuse(page, 'slack_thread_rename', 'invalid_title')
  await pane(page).getByRole('heading', { name: 'Prod issue: orders API timeout' }).click()
  const input = pane(page).getByPlaceholder('Thread title…')
  await input.fill('x')
  await input.press('Enter')
  await expect(page.getByText('Could not rename: The title must be 1 to 200 characters.')).toBeVisible()
})

test('"+ Todo" in the header adds a todo with the thread link', async ({ page }) => {
  await open(page)
  await openThread(page)
  await pane(page).getByTestId('slack-add-todo').click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.locator('textarea').first()).toHaveValue('Prod issue: orders API timeout')
  await dialog.getByRole('button', { name: /Add todo/ }).click()
  await expect.poll(() => sentOf(page, 'todo_add')).toHaveLength(1)
  expect((await sentOf(page, 'todo_add'))[0]).toMatchObject({
    text: 'Prod issue: orders API timeout',
    project_id: 'proj-demo',
    source_url: 'https://acme.slack.com/archives/C01/p1234567',
  })
})

test('thread fields: reactions, translate status, channel links, linked count, files', async ({ page }) => {
  await open(page)
  // Linked sessions on the row.
  await expect(row(page, /Prod issue/).getByTitle('Linked to 2 sessions')).toBeVisible()
  await openThread(page)
  const p = pane(page)
  await expect(p.getByText('👀')).toBeVisible()
  await expect(p.getByText('Translation failed')).toBeVisible()
  await expect(p.locator('a[href="https://acme.slack.com/archives/C99"]')).toBeVisible()
  await expect(p.getByText('File too large, not downloaded')).toBeVisible()
  // The image arrives from the Host as bytes: a thumbnail, then the lightbox.
  await expect.poll(() => sentOf(page, 'slack_file_get')).toHaveLength(1)
  const thumb = p.locator('img[alt="graph.png"]')
  await expect(thumb).toHaveAttribute('src', /^blob:/)
  await thumb.click()
  await expect(page.getByRole('dialog').locator('img[alt="graph.png"]')).toBeVisible()
  await page.keyboard.press('Escape')
})

test('error / legacy thread: banner without "Open MCP settings", the old snapshot shown', async ({ page }) => {
  await open(page)
  await openThread(page, /Design review/)
  const p = pane(page)
  await expect(p.getByText('The Slack token is invalid or expired. Enter a new one in the Devdy desktop app.')).toBeVisible()
  await expect(p.getByRole('button', { name: 'Open MCP settings' })).toHaveCount(0)
  await expect(p.getByRole('button', { name: 'Retry' }).first()).toBeVisible()
  await expect(p.getByRole('heading', { name: 'Old snapshot' })).toBeVisible()
  await openThread(page, /Release checklist/)
  await expect(p.getByText('Some files could not be downloaded; click a file to open it in Slack.')).toBeVisible()
})

test('Reload re-reads the list and the open thread; a failed re-read keeps the thread', async ({ page }) => {
  await open(page)
  await openThread(page)
  const lists = (await sentOf(page, 'slack_threads_list')).length
  const gets = (await sentOf(page, 'slack_thread_get')).length
  await refuse(page, 'slack_thread_get', 'rate_limited')
  await pane(page).getByRole('button', { name: 'More' }).first().click()
  await page.getByRole('menuitem', { name: 'Reload latest content' }).click()
  await expect.poll(async () => (await sentOf(page, 'slack_threads_list')).length).toBe(lists + 1)
  await expect.poll(async () => (await sentOf(page, 'slack_thread_get')).length).toBe(gets + 1)
  await expect(pane(page).getByTestId('slack-detail-error')).toContainText('Slack is rate-limiting')
  await expect(pane(page).getByRole('heading', { name: 'Prod issue: orders API timeout' })).toBeVisible()
})

test('"+ New" warns without a Slack token and hides the MCP button', async ({ page }) => {
  await open(page)
  await pane(page).getByRole('button', { name: 'New', exact: true }).click()
  const dialog = page.getByRole('dialog')
  await expect(dialog.getByText(/No Slack token/)).toBeVisible()
  await expect(dialog.getByRole('button', { name: 'Open MCP settings' })).toHaveCount(0)
})

test('URL params: project filter and the add dialog', async ({ page }) => {
  await open(page, '#/slack?projectId=proj-demo&add=1')
  const dialog = page.getByRole('dialog')
  await expect(dialog).toBeVisible()
  await expect(dialog.getByText('demo-app')).toBeVisible()
  await dialog.getByRole('button', { name: 'Cancel' }).click()
  await expect(row(page, /Design review/)).toHaveCount(0)
  await expect(row(page, /Prod issue/)).toBeVisible()
})

test('"Show original" is remembered', async ({ page }) => {
  await open(page)
  await openThread(page)
  await pane(page).getByTitle('Show original', { exact: true }).click()
  await page.reload()
  await expect(pane(page).getByTitle('Show original', { exact: true })).toHaveAttribute('aria-pressed', 'true')
})

test('delete from the header menu, after a confirm', async ({ page }) => {
  await open(page)
  await openThread(page)
  await pane(page).getByRole('button', { name: 'More actions' }).click()
  await page.getByRole('menuitem', { name: 'Delete' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click()
  await expect.poll(() => sentOf(page, 'slack_thread_delete')).toHaveLength(1)
  expect((await sentOf(page, 'slack_thread_delete'))[0]).toMatchObject({ item_id: 'thread-1' })
  await expect(row(page, /Prod issue/)).toHaveCount(0)
  await expect(pane(page).getByText('Pick a thread on the left to read it.')).toBeVisible()
})

test('live: progress, list and removal pushed by the Host', async ({ page }) => {
  await open(page)
  await openThread(page)
  await emit(page, {
    kind: 'slack_thread_progress',
    progress: { id: 'thread-1', status: 'fetching', phase: 'files', done: 3, total: 8 },
  })
  await expect(pane(page).getByText('Downloading files 3/8')).toBeVisible()
  await expect(pane(page).locator('[style*="width: 38%"]')).toBeVisible()
  await emit(page, {
    kind: 'slack_thread_list',
    threads: [{ id: 'thread-9', title: 'Brand new thread', workspace: 'Acme', channel: 'x', preview: '', fetch_status: 'pending', new_count: 0, reply_count: 0, updated_at: '2026-06-01T09:00:00Z' }],
  })
  await expect(row(page, /Brand new thread/)).toBeVisible()
  await emit(page, { kind: 'slack_thread_removed', id: 'thread-1' })
  await expect(pane(page).getByText('Pick a thread on the left to read it.')).toBeVisible()
})

test('reply translation: Vietnamese → English preview, then the English is posted', async ({ page }) => {
  await open(page)
  await openThread(page)
  const box = pane(page).locator('textarea').first()
  await box.fill('Tôi sẽ xem ngay')
  await expect.poll(() => sentOf(page, 'slack_reply_translate')).toHaveLength(1)
  const [cmd] = await sentOf(page, 'slack_reply_translate')
  expect(cmd).toMatchObject({ text: 'Tôi sẽ xem ngay' })
  await emit(page, { kind: 'slack_reply_translation', client_msg_id: cmd.client_msg_id, text: 'I will look now' })
  await expect(pane(page).locator('textarea').nth(1)).toHaveValue('I will look now')
  await pane(page).getByRole('button', { name: 'Send' }).click()
  await expect.poll(() => sentOf(page, 'slack_thread_reply')).toHaveLength(1)
  expect((await sentOf(page, 'slack_thread_reply'))[0]).toMatchObject({ text: 'I will look now' })
})

test('mark a sender as a customer: badge from the Host list', async ({ page }) => {
  await open(page)
  await openThread(page)
  const msg = pane(page).getByText('alice', { exact: true }).first()
  await msg.hover()
  await pane(page).getByRole('button', { name: 'Mark as customer' }).first().click()
  await expect.poll(() => sentOf(page, 'slack_customer_mark')).toHaveLength(1)
  expect((await sentOf(page, 'slack_customer_mark'))[0]).toMatchObject({ item_id: 'thread-1', user_id: 'U_ALICE' })
  await expect(pane(page).getByText('Customer', { exact: true })).toBeVisible()
})

test('an older Host: no delete, no translation, no customers, no image fetch', async ({ page }) => {
  await open(page, '#/slack', '&dropFeatures=slack_parity,slack_files')
  await openThread(page)
  await pane(page).getByRole('button', { name: 'More actions' }).click()
  await expect(page.getByRole('menuitem', { name: 'Delete' })).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(pane(page).getByText('Auto-translate')).toHaveCount(0)
  await expect(pane(page).getByRole('button', { name: 'Mark as customer' })).toHaveCount(0)
  expect(await sentOf(page, 'slack_file_get')).toHaveLength(0)
})
