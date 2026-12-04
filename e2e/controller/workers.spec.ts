// The desktop layout's session pane: the Worker and Messages side panels over
// the fake Host (`conductor` fixture: run-alpha conducts a running, a waiting
// and a finished worker, the finished one in another project).
import { expect, test, type Page } from '@playwright/test'
import { LINK, NOW, prepare } from './helpers'

const RUN = '/controller.html?fixture=conductor&layout=desktop#/p/proj-demo/run/run-alpha'

const pane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="run"]')
const workersPanel = (page: Page) => pane(page).getByRole('region', { name: 'Workers' })

type Sent = { action: string; run_id?: string; item_id?: string; max_workers?: number }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}

test.use({ viewport: { width: 1440, height: 900 } })

test('the worker panel lists the conductor’s workers, finished ones too', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  const panel = workersPanel(page)
  // Opens by itself for a session with workers (no panel chosen yet).
  await expect(panel).toBeVisible()
  expect((await sent(page)).some((c) => c.action === 'conductor_workers_list' && c.run_id === 'run-alpha')).toBe(true)
  await expect(panel).toContainText('3/4')
  // Newest activity first; the stored title keeps its role.
  const rows = panel.locator('button[title]').filter({ hasText: /\[\w+\]/ })
  await expect(rows).toHaveText([
    /\[fixer\] Move the redirect read after the cookie write/,
    /\[tester\] Add a login redirect test/,
    /\[docs\] Document the redirect rule/,
  ])
  // The waiting worker carries the permission marker; the other-project one its project.
  await expect(rows.nth(1).getByTitle('Needs permission')).toBeVisible()
  await expect(rows.nth(2)).toContainText('website')
  // Strip button: count badge.
  const strip = pane(page).getByRole('navigation', { name: 'Side panels' })
  await expect(strip.getByRole('button', { name: 'Close Workers' })).toContainText('3')
})

test('opening a worker shows its session in the pane; Back returns', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  const panel = workersPanel(page)
  await panel.getByRole('button', { name: /Move the redirect read/ }).click()
  await expect(pane(page).getByText('the redirect now waits for the session cookie')).toBeVisible()
  await expect(page).toHaveURL(/#\/p\/proj-demo\/run\/worker-fix$/)
  expect((await sent(page)).some((c) => c.action === 'open_run' && c.run_id === 'worker-fix')).toBe(true)
  // The panel stays on the conductor's workers, the open one highlighted.
  await expect(panel.getByRole('button', { name: /Move the redirect read/ })).toBeVisible()
  await panel.getByRole('button', { name: 'Back to session' }).click()
  await expect(page).toHaveURL(/#\/p\/proj-demo\/run\/run-alpha$/)
  await expect(pane(page).getByText('I found the problem').first()).toBeVisible()
  // A worker of another project opens under its own project.
  await panel.getByRole('button', { name: /Document the redirect rule/ }).click()
  await expect(page).toHaveURL(/#\/p\/proj-site\/run\/worker-docs$/)
  await expect(workersPanel(page).getByRole('button', { name: 'Back to session' })).toBeVisible()
})

test('the ⋯ menu steps the worker limit and has no bulk settings', async ({ page }) => {
  // A running clock (the limit applies after a debounce), stored session.
  await page.clock.install({ time: NOW })
  const token = { ...LINK, token: 'fake-session-token', last_used_at: NOW.getTime() }
  await page.addInitScript((t) => localStorage.setItem('devdy.controller.session.v1', JSON.stringify(t)), token)
  await page.goto(RUN)
  const panel = workersPanel(page)
  await expect(panel).toBeVisible()
  await panel.getByRole('button', { name: 'Worker settings' }).click()
  const menu = page.getByRole('menu')
  await expect(menu.getByText('Worker limit')).toBeVisible()
  await expect(menu.getByText('Engine / model / account for all workers…')).toHaveCount(0)
  await menu.getByRole('button', { name: 'More workers' }).click()
  await menu.getByRole('button', { name: 'More workers' }).click()
  await expect(panel).toContainText('3/6')
  // Applied once, after the clicks settle.
  await page.clock.runFor(500)
  await expect
    .poll(async () => (await sent(page)).filter((c) => c.action === 'conductor_set_max_workers').map((c) => c.max_workers))
    .toEqual([6])
  await menu.getByRole('button', { name: 'Fewer workers' }).click()
  await page.clock.runFor(500)
  await expect
    .poll(async () => (await sent(page)).filter((c) => c.action === 'conductor_set_max_workers').map((c) => c.max_workers))
    .toEqual([6, 5])
  await expect(panel).toContainText('3/5')
})

test('a running worker stops from its right-click menu', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  const panel = workersPanel(page)
  await panel.getByRole('button', { name: /Move the redirect read/ }).click({ button: 'right' })
  await page.getByRole('menuitem', { name: 'Stop worker' }).click()
  await expect
    .poll(async () => (await sent(page)).find((c) => c.action === 'conductor_worker_cancel'))
    .toMatchObject({ run_id: 'run-alpha', item_id: 'worker-fix' })
  // A finished worker has nothing to stop.
  await panel.getByRole('button', { name: /Document the redirect rule/ }).click({ button: 'right' })
  await expect(page.getByRole('menuitem', { name: 'Stop worker' })).toHaveCount(0)
})

test('the messages panel lists the prompts and jumps to one', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  const run = pane(page)
  await expect(run.getByText('I found the problem').first()).toBeVisible()
  await run.getByRole('button', { name: 'Open Messages' }).click()
  const panel = run.getByRole('region', { name: 'Messages' })
  await expect(panel.locator('[data-seq]')).toHaveText([
    /The login page redirects to a blank screen/,
    /Also make sure the docs mention the new redirect rule/,
  ])
  await panel.locator('[data-seq="0"]').click()
  await expect(panel.locator('[data-seq="0"]')).toHaveAttribute('aria-current', 'true')
})

test('an older Host without conductor workers has no Worker panel', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(`${RUN.replace('fixture=conductor', 'fixture=conductor&dropFeatures=conductor_workers')}`)
  const run = pane(page)
  await expect(run.getByText('I found the problem').first()).toBeVisible()
  await expect(run.getByRole('button', { name: 'Open Messages' })).toBeVisible()
  await expect(run.getByRole('button', { name: /Workers/ })).toHaveCount(0)
  expect((await sent(page)).some((c) => c.action === 'conductor_workers_list')).toBe(false)
})
