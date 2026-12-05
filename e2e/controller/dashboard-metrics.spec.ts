// Desktop-layout Dashboard: session rows carry the desktop's context ring
// from `process_list.run_metrics` (host feature `run_metrics`;
// `dashboard-metrics` fixture: run-alpha at 85%, worker-1 at 42%, worker-2
// just compacted, run-solo before any usage). An older Host
// (`dashboard-workers`, no `run_metrics`) keeps the rings unknown.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

test.use({ viewport: { width: 1440, height: 900 } })

async function openDashboard(page: Page, fixture = 'dashboard-metrics') {
  await prepare(page, { token: true })
  await page.goto(`/controller.html?fixture=${fixture}&layout=desktop#/dashboard`)
  await expect(page.locator('[data-pane="left"] [data-pane-key="dashboard"]')).toBeVisible()
}

const tray = (page: Page) => page.locator('[data-pane-key="dashboard"] [role="list"]').first()
const row = (page: Page, id: string) => tray(page).locator(`[data-session-id="${id}"]`)
/** The context ring of a row (its tooltip carries the percentage). */
const ring = (page: Page, id: string) => row(page, id).locator('[title^="Context"]')

test('rows show the context ring with the desktop tones and tooltips', async ({ page }) => {
  await openDashboard(page)
  await page.getByRole('button', { name: 'Expand all' }).click()

  // Nearly full: warning tone, as on the desktop.
  await expect(ring(page, 'run-alpha')).toHaveAttribute('title', 'Context window 85% full')
  await expect(ring(page, 'run-alpha')).toContainText('85%')
  await expect(ring(page, 'run-alpha').locator('circle.stroke-warning')).toHaveCount(1)
  await expect(ring(page, 'run-alpha').getByText('85%', { exact: true })).toHaveClass(/text-warning/)

  // A worker on a 1M window.
  await expect(ring(page, 'worker-1')).toHaveAttribute('title', 'Context window 42% full')
  await expect(ring(page, 'worker-1').locator('circle.stroke-primary\\/80')).toHaveCount(1)

  // Just compacted: 0%, no arc.
  await expect(ring(page, 'worker-2')).toHaveAttribute('title', 'Context window 0% full')
  await expect(ring(page, 'worker-2').locator('circle')).toHaveCount(1)

  // No usage seen yet, and a worker the Host sent nothing for: unknown.
  await expect(ring(page, 'run-solo')).toHaveAttribute('title', 'Context use not known yet')
  await expect(ring(page, 'worker-3')).toHaveAttribute('title', 'Context use not known yet')
})

test('the gauges follow the next process_list poll', async ({ page }) => {
  await openDashboard(page)
  await expect(ring(page, 'run-alpha')).toHaveAttribute('title', 'Context window 85% full')
  await page.evaluate(() =>
    window.__controllerFake!.emit({
      kind: 'process_list', entries: [], cpu_history: [], rss_history: [],
      run_metrics: [{ run_id: 'run-alpha', cpu: 1, rss_bytes: 1024, context_used: 20_000, context_limit: 200_000 }],
    }),
  )
  await expect(ring(page, 'run-alpha')).toHaveAttribute('title', 'Context window 10% full')
  await expect(ring(page, 'run-solo')).toHaveAttribute('title', 'Context use not known yet')
  // No extra polling: the gauges ride the Dashboard's process list.
  const sent = await page.evaluate(() => window.__controllerFake!.sent)
  expect(sent.some((c) => c.action !== 'list_processes' && /metric/.test(c.action ?? ''))).toBe(false)
})

test('an older Host: no gauges even if a frame carried them', async ({ page }) => {
  await openDashboard(page, 'dashboard-workers')
  await expect(row(page, 'run-alpha')).toBeVisible()
  await page.evaluate(() =>
    window.__controllerFake!.emit({
      kind: 'process_list', entries: [], cpu_history: [], rss_history: [],
      run_metrics: [{ run_id: 'run-alpha', cpu: 1, rss_bytes: 1024, context_used: 20_000, context_limit: 200_000 }],
    }),
  )
  await expect(ring(page, 'run-alpha')).toHaveAttribute('title', 'Context use not known yet')
  await expect(ring(page, 'run-alpha')).toContainText('–')
})
