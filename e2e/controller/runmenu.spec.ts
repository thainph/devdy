// The desktop layout's session menu (rail, Dashboard History, Worker panel)
// and the Dashboard's History over the fake Host (`runmenu` fixture: the
// default runs plus host feature `run_menu`, a History page, a leftover
// process and the activity series).
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const DASHBOARD = '/controller.html?fixture=runmenu&layout=desktop#/dashboard'
const RUN = '/controller.html?fixture=runmenu&layout=desktop#/p/proj-demo/run/run-alpha'

type Sent = { action: string; run_id?: string; enabled?: boolean; query?: string; unread_only?: boolean; run_ids?: string[]; project_id?: string; title?: string; item_ids?: string[] }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}
async function grantClipboard(page: Page): Promise<void> {
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
}

const dashboard = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="dashboard"]')
const historyTray = (page: Page) => dashboard(page).getByRole('region', { name: 'History' })

async function openDashboard(page: Page, url = DASHBOARD): Promise<void> {
  await prepare(page, { token: true })
  await page.goto(url)
  await expect(dashboard(page)).toBeVisible()
}

test.use({ viewport: { width: 1440, height: 900 } })

test.describe('dashboard history', () => {
  test('opens on Unread with the desktop rows; All shows every run', async ({ page }) => {
    await openDashboard(page)
    const tray = historyTray(page)
    // Unread first, as on the desktop.
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'run_history_list')).toMatchObject({ unread_only: true })
    await expect(tray).toContainText('1 unread')
    await expect(tray).toContainText('Add pagination to the orders API')
    await expect(tray).not.toContainText('Upgrade the build toolchain')
    await tray.getByRole('button', { name: 'All', exact: true }).click()
    // Full row details: repo#n for a PR, workers for a conductor, the account.
    await expect(tray).toContainText('acme/website#42')
    await expect(tray).toContainText('2 workers')
    await expect(tray).toContainText('Work')
    await expect(tray).toContainText('#42 Speed up the build')
  })

  test('"/" focuses the search, which asks the Host', async ({ page }) => {
    await openDashboard(page)
    await dashboard(page).getByRole('heading', { name: 'History' }).click()
    await page.keyboard.press('/')
    const search = historyTray(page).getByPlaceholder('Search by session name…')
    await expect(search).toBeFocused()
    await search.fill('pagination')
    await expect.poll(async () => (await sent(page)).filter((c) => c.action === 'run_history_list').at(-1)).toMatchObject({ query: 'pagination' })
  })

  test('mark all read, then Undo', async ({ page }) => {
    await openDashboard(page)
    const tray = historyTray(page)
    await tray.getByRole('button', { name: 'Mark all as read' }).click()
    await expect(tray).not.toContainText('1 unread')
    await expect.poll(async () => (await sent(page)).some((c) => c.action === 'runs_mark_all_seen')).toBe(true)
    await page.getByRole('button', { name: 'Undo' }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'runs_mark_unread')).toMatchObject({ run_ids: ['run-beta'] })
    await expect(tray).toContainText('1 unread')
  })

  test('a row’s right-click: the desktop items; Protect goes to the Host', async ({ page }) => {
    await openDashboard(page)
    const tray = historyTray(page)
    await tray.getByRole('button', { name: 'All', exact: true }).click()
    await tray.getByRole('button', { name: /Speed up the build/ }).click({ button: 'right' })
    const items = page.getByRole('menuitem')
    for (const name of [
      'Open session',
      'Open this PR on GitHub',
      'Re-fetch this PR content from GitHub (keeps AI result)',
      'Mark as unread',
      'Rename',
      'Unpin from top',
      'Protect',
      'Copy PR link',
      'Copy session ID',
      'Copy log file path',
      'View log file',
      'Delete this run',
    ]) {
      await expect(items.filter({ hasText: name }).first()).toBeVisible()
    }
    await items.filter({ hasText: /^\s*Protect\s*$/ }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'run_set_protected')).toMatchObject({ run_id: 'run-gamma', enabled: true })
    await expect(page.getByText('Run protected')).toBeVisible()
  })

  test('copy the session id and view the log', async ({ page }) => {
    await grantClipboard(page)
    await openDashboard(page)
    const row = historyTray(page).getByRole('button', { name: /Add pagination/ })
    await row.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Copy session ID' }).click()
    await expect(page.getByText('Session ID copied')).toBeVisible()
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe('run-beta')
    await row.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'View log file' }).click()
    const viewer = page.getByRole('dialog', { name: '~/work/demo-app/.devdy/runs/run-beta.log' })
    await expect(viewer).toBeVisible()
    await expect(viewer).toContainText('"subtype":"init"')
  })

  test('delete asks first, then the Host deletes', async ({ page }) => {
    await openDashboard(page)
    await historyTray(page).getByRole('button', { name: /Add pagination/ }).click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Delete this run' }).click()
    const dialog = page.getByRole('dialog', { name: 'Delete run' })
    await expect(dialog).toBeVisible()
    await dialog.getByRole('button', { name: 'Delete' }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'run_delete')).toMatchObject({ run_id: 'run-beta' })
    await expect(historyTray(page)).not.toContainText('Add pagination to the orders API')
  })

  test('the tray’s keys stay off behind a confirm (Enter does not open a session)', async ({ page }) => {
    await openDashboard(page)
    await page.getByRole('button', { name: 'Clean up' }).click()
    await expect(page.getByText('Stop all leftovers').last()).toBeVisible()
    // Behind the dialog: j would pick the running session…
    await page.keyboard.press('j')
    await page.keyboard.press('Escape')
    // …and Enter would open it.
    await dashboard(page).getByRole('heading', { name: 'History' }).click()
    await page.keyboard.press('Enter')
    await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toHaveCount(0)
    await expect(dashboard(page)).toBeVisible()
  })

  test('clean up: busy while it runs, then the Host’s count', async ({ page }) => {
    await openDashboard(page)
    await page.getByRole('button', { name: 'Clean up' }).click()
    await page.getByRole('button', { name: 'Stop all leftovers' }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'cleanup_leftovers')).toMatchObject({ item_ids: ['proc-leftover'] })
    await expect(page.getByText('Stopped 1 process')).toBeVisible()
  })

  test('the leftovers count opens Processes on its leftovers', async ({ page }) => {
    await openDashboard(page)
    await page.getByTitle('Review leftover processes').click()
    const procs = page.locator('[data-pane-key="processes"]')
    await expect(procs).toBeVisible()
    await expect(procs.getByRole('button', { name: /^Leftovers/ })).toHaveAttribute('aria-pressed', 'true')
  })

  test('the activity chart reads the Host’s series', async ({ page }) => {
    await openDashboard(page)
    await expect(dashboard(page).getByRole('img', { name: /Combined activity/ })).toBeVisible()
  })

  test('an older Host keeps the plain list and no extra items', async ({ page }) => {
    await openDashboard(page, `${DASHBOARD.replace('#', '&dropFeatures=run_menu#')}`)
    await expect(historyTray(page)).toContainText('Add pagination to the orders API')
    await expect(historyTray(page).getByRole('button', { name: 'Unread', exact: true })).toHaveCount(0)
    expect((await sent(page)).some((c) => c.action === 'run_history_list')).toBe(false)
  })
})

test.describe('session rail menu', () => {
  const pane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="run"]')

  test('rename edits the row in place', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(RUN)
    await pane(page).getByRole('button', { name: /Add pagination/ }).click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Rename' }).click()
    const input = pane(page).locator('input:focus')
    await expect(input).toHaveValue('Add pagination to the orders API')
    await input.fill('Paginate orders')
    await input.press('Enter')
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'run_rename')).toMatchObject({ run_id: 'run-beta', title: 'Paginate orders' })
    await expect(page.getByText('Run renamed')).toBeVisible()
  })

  test('the Menu key opens it on the focused row; a live session offers Stop', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(RUN)
    // The Menu key / Shift+F10 fire `contextmenu` at 0,0 on the focused row.
    const row = pane(page).getByRole('button', { name: /Fix the login redirect/ }).first()
    await row.focus()
    await row.dispatchEvent('contextmenu', { clientX: 0, clientY: 0, button: 2 })
    await expect(page.getByRole('menuitem', { name: /Stop session/ })).toBeVisible()
    await expect(page.getByRole('menuitem', { name: 'Delete this run' })).toHaveCount(0)
  })

  test('⋯ Clear all asks, then clears the project', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(RUN)
    await pane(page).getByRole('button', { name: 'More' }).click()
    await page.getByRole('menuitem', { name: 'Clear all' }).click()
    await page.getByRole('button', { name: 'Delete all' }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'runs_clear_all')).toMatchObject({ project_id: 'proj-demo' })
    await expect(page.getByText('All runs deleted')).toBeVisible()
  })
})
