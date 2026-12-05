// Desktop-layout Dashboard: conductor sessions nest their running workers as
// on the desktop app (`dashboard-workers` fixture: run-alpha conducts five
// live workers from `run_list.workers`, host feature `run_list_workers`;
// run-solo is a conductor before its first worker). An older Host
// (`dashboard-workers-old`) keeps the flat list.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

test.use({ viewport: { width: 1440, height: 900 } })

async function openDashboard(page: Page, fixture = 'dashboard-workers') {
  await prepare(page, { token: true })
  await page.goto(`/controller.html?fixture=${fixture}&layout=desktop#/dashboard`)
  await expect(page.locator('[data-pane="left"] [data-pane-key="dashboard"]')).toBeVisible()
}

const tray = (page: Page) => page.locator('[data-pane-key="dashboard"] [role="list"]').first()
const row = (page: Page, id: string) => tray(page).locator(`[data-session-id="${id}"]`)

test('a conductor shows "▸ N workers" and expands to its workers, indented', async ({ page }) => {
  await openDashboard(page)
  await expect(row(page, 'run-alpha')).toBeVisible()
  // Five workers, none needing you: collapsed by default (more than four).
  const pill = row(page, 'run-alpha').getByRole('button', { name: 'Show 5 workers' })
  await expect(pill).toHaveText('5 workers')
  await expect(pill).toHaveAttribute('aria-expanded', 'false')
  await expect(row(page, 'worker-1')).toHaveCount(0)

  await pill.click()
  await expect(row(page, 'run-alpha').getByRole('button', { name: 'Hide 5 workers' })).toHaveAttribute('aria-expanded', 'true')
  for (const id of ['worker-1', 'worker-2', 'worker-3', 'worker-4', 'worker-5']) await expect(row(page, id)).toBeVisible()
  // Workers sit under their parent with the tree connector; the last one closes it.
  await expect(tray(page).locator('.rt-conn')).toHaveCount(5)
  await expect(tray(page).locator('.rt-conn.is-last')).toHaveCount(1)
  const ids = await tray(page).locator('[data-session-id]').evaluateAll((els) => els.map((e) => e.getAttribute('data-session-id')))
  const at = ids.indexOf('run-alpha')
  expect(ids.slice(at + 1, at + 6).sort()).toEqual(['worker-1', 'worker-2', 'worker-3', 'worker-4', 'worker-5'])
  // A conductor with live workers and no tool known to run waits on them; the session count includes them.
  await expect(row(page, 'run-alpha')).toHaveAttribute('data-state', 'idle')
  await expect(page.getByRole('region', { name: 'Sessions', exact: true })).toContainText('7')
})

test('Expand all / Collapse all, and the hand choice is remembered', async ({ page }) => {
  await openDashboard(page)
  await page.getByRole('button', { name: 'Expand all' }).click()
  await expect(row(page, 'worker-3')).toBeVisible()
  await page.getByRole('button', { name: 'Collapse all' }).click()
  await expect(row(page, 'worker-3')).toHaveCount(0)
  await row(page, 'run-alpha').getByRole('button', { name: 'Show 5 workers' }).click()
  await expect(row(page, 'worker-3')).toBeVisible()

  // Leave the Dashboard and come back: still open.
  await row(page, 'worker-2').getByRole('button').first().click()
  await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
  await page.goto('/controller.html?fixture=dashboard-workers&layout=desktop#/dashboard')
  await expect(row(page, 'run-alpha')).toBeVisible()
  await expect(row(page, 'worker-3')).toBeVisible()
})

test('a worker that needs you is counted on the collapsed pill and opens it', async ({ page }) => {
  await openDashboard(page)
  await page.getByRole('button', { name: 'Collapse all' }).click()
  await expect(row(page, 'worker-4')).toHaveCount(0)
  await page.evaluate(() =>
    window.__controllerFake!.emit({
      kind: 'permission_request', run_id: 'worker-4', request_id: 'req-w4', tool: 'Bash',
      input: { command: 'pnpm test' }, conductor_run_id: 'run-alpha',
    }),
  )
  // The hand choice (collapsed) wins, but the pill says a worker needs you.
  await expect(row(page, 'run-alpha').getByRole('button', { name: 'Show 5 workers · 1 need you' })).toBeVisible()
  await row(page, 'run-alpha').getByRole('button', { name: 'Show 5 workers · 1 need you' }).click()
  await expect(row(page, 'worker-4')).toHaveAttribute('data-state', 'waiting')
  // A finished worker leaves the tree at once.
  await page.evaluate(() => window.__controllerFake!.emit({ kind: 'done', run_id: 'worker-5', status: 'done' }))
  await expect(row(page, 'worker-5')).toHaveCount(0)
  await expect(row(page, 'run-alpha').getByRole('button', { name: 'Hide 4 workers' })).toBeVisible()
})

test('a worker row opens its session; right-click gives the session menu', async ({ page }) => {
  await openDashboard(page)
  await page.getByRole('button', { name: 'Expand all' }).click()
  await row(page, 'worker-2').click({ button: 'right' })
  const menu = page.getByRole('menu')
  await expect(menu).toBeVisible()
  await expect(menu.getByRole('menuitem', { name: 'Open session', exact: true })).toBeVisible()
  await page.keyboard.press('Escape')

  await row(page, 'worker-2').getByRole('button').first().click()
  await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
  const sent = await page.evaluate(() => window.__controllerFake!.sent)
  expect(sent.some((c) => c.action === 'open_run' && c.run_id === 'worker-2')).toBe(true)
  // The tree comes from the pushed run list: no per-conductor worker polling.
  expect(sent.some((c) => c.action === 'conductor_workers_list')).toBe(false)
})

test('a conductor before its first worker, and its History row with the worker count', async ({ page }) => {
  await openDashboard(page)
  await expect(row(page, 'run-solo')).toBeVisible()
  await expect(row(page, 'run-solo').getByRole('button', { name: /workers?$/ })).toHaveCount(0)
  const history = page.getByRole('region', { name: 'History', exact: true })
  await history.getByRole('button', { name: 'All', exact: true }).click()
  await expect(history.getByText('Ship the checkout redesign')).toBeVisible()
  await expect(history.getByText('6 workers')).toBeVisible()
})

test('an older Host: the flat list, no worker rows', async ({ page }) => {
  await openDashboard(page, 'dashboard-workers-old')
  await expect(row(page, 'run-alpha')).toBeVisible()
  await expect(tray(page).locator('[data-session-id^="worker-"]')).toHaveCount(0)
  await expect(row(page, 'run-alpha').getByRole('button', { name: /Show \d+ workers?/ })).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Expand all' })).toBeDisabled()
  // Its plain History list still says how many workers a conductor had.
  const history = page.getByRole('region', { name: 'History', exact: true })
  await expect(history.getByRole('button', { name: /Upgrade the build toolchain/ })).toContainText('2 workers')
})

test('a conductor using a tool shows running with its now line (process_list.run_now)', async ({ page }) => {
  await openDashboard(page)
  await expect(row(page, 'run-alpha')).toHaveAttribute('data-state', 'idle')
  await page.evaluate(() =>
    window.__controllerFake!.emit({
      kind: 'process_list', entries: [], cpu_history: [], rss_history: [],
      run_now: [
        { run_id: 'run-alpha', current_tool: { name: 'Bash', summary: 'pnpm test', started_at: new Date().toISOString() }, last_event_at: new Date().toISOString() },
        { run_id: 'worker-1', last_tool: { name: 'Read', summary: 'cart.test.ts', started_at: new Date().toISOString() }, last_event_at: new Date().toISOString() },
      ],
    }),
  )
  await expect(row(page, 'run-alpha')).toHaveAttribute('data-state', 'running')
  // The now line reads in the row's tooltip, as on the desktop.
  await expect(row(page, 'run-alpha').getByRole('button').first()).toHaveAttribute('title', /pnpm test/)
  await page.getByRole('button', { name: 'Expand all' }).click()
  await expect(row(page, 'worker-1').getByRole('button').first()).toHaveAttribute('title', /cart\.test\.ts/)
})
