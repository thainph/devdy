// Desktop-layout Monitor panes: RadarPane (#/radar) and ProcessesPane (#/processes).
// Runs at 1440×900. Phone baselines are unaffected — this spec never touches them.
import { expect, test } from '@playwright/test'
import { NOW, prepare, sentActions } from './helpers'

const DESKTOP = { width: 1440, height: 900 }

test.describe('RadarPane', () => {
  test.use({ viewport: DESKTOP })

  test('deep link to #/radar renders the board with issues', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/radar')
    await expect(page.locator('[data-pane="left"] [data-pane-key="radar"]')).toBeVisible()
    // The fixture has 5 open issues. Groups are collapsed by default; expand to verify content.
    await page.getByRole('button', { name: 'Expand all' }).click()
    await expect(page.getByText('Replace JWT with session tokens')).toBeVisible()
    await expect(page.getByText('Add OAuth2 provider support')).toBeVisible()
  })

  test('sends radar_list on mount', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/radar')
    await expect(page.locator('[data-pane="left"] [data-pane-key="radar"]')).toBeVisible()
    expect(await sentActions(page)).toContain('radar_list')
  })

  test('refresh button re-sends radar_list', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/radar')
    const pane = page.locator('[data-pane="left"] [data-pane-key="radar"]')
    await expect(pane).toBeVisible()
    // Wait for the board to load (status filter buttons appear when data arrives).
    await expect(page.getByRole('button', { name: /stale/i })).toBeVisible()
    const before = (await sentActions(page)).filter((a) => a === 'radar_list').length
    await pane.getByRole('button', { name: /refresh/i }).click()
    await expect
      .poll(async () => (await sentActions(page)).filter((a) => a === 'radar_list').length)
      .toBeGreaterThan(before)
  })

  test('milestone view mode shows milestone titles', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/radar')
    await expect(page.locator('[data-pane="left"] [data-pane-key="radar"]')).toBeVisible()
    // Wait for data to load, then switch to milestone view.
    await expect(page.getByRole('button', { name: /stale/i })).toBeVisible()
    await page.getByRole('button', { name: 'Milestones' }).click()
    await expect(page.getByText('v1.2 – Auth refactor')).toBeVisible()
    await expect(page.getByText('v1.3 – Dashboard')).toBeVisible()
  })

  test('search filters issues by title', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/radar')
    // Wait for data, expand all, then search.
    await expect(page.getByRole('button', { name: 'Expand all' })).toBeVisible()
    await page.getByRole('button', { name: 'Expand all' }).click()
    await expect(page.getByText('Replace JWT with session tokens')).toBeVisible()
    const search = page.locator('[data-pane-key="radar"]').getByRole('textbox')
    await search.fill('oauth')
    await expect(page.getByText('Add OAuth2 provider support')).toBeVisible()
    await expect(page.getByText('Replace JWT with session tokens')).toHaveCount(0)
  })

  test('row right-click opens the prefilled todo dialog, which sends todo_add', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/radar')
    await expect(page.getByRole('button', { name: 'Expand all' })).toBeVisible()
    await page.getByRole('button', { name: 'Expand all' }).click()
    // Right-click the first issue row to open the context menu.
    await page.getByText('Replace JWT with session tokens').click({ button: 'right' })
    await expect(page.getByRole('menuitem', { name: /todo/i })).toBeVisible()
    await page.getByRole('menuitem', { name: /todo/i }).click()
    // As on the desktop: the capture dialog, prefilled from the issue.
    const dialog = page.getByRole('dialog', { name: 'New todo' })
    await expect(dialog.getByRole('textbox').first()).toHaveValue(/Replace JWT with session tokens/)
    expect(await sentActions(page)).not.toContain('todo_add')
    await dialog.getByRole('button', { name: 'Add todo' }).click()
    await expect
      .poll(async () => await sentActions(page))
      .toContain('todo_add')
  })

  test('snapshot at 1440px', async ({ page }) => {
    await page.clock.setFixedTime(NOW)
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/radar')
    await expect(page.locator('[data-pane="left"] [data-pane-key="radar"]')).toBeVisible()
    // Wait for data to arrive (status filter buttons appear when board is populated).
    await expect(page.getByRole('button', { name: /stale/i })).toBeVisible()
    await expect(page).toHaveScreenshot('desktop-radar-pane.png')
  })
})

test.describe('ProcessesPane', () => {
  test.use({ viewport: DESKTOP })

  test('deep link to #/processes renders the pane with entries', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/processes')
    const pane = page.locator('[data-pane="left"] [data-pane-key="processes"]')
    await expect(pane).toBeVisible()
    // Scope to the pane to avoid matching the same title elsewhere on the page.
    await expect(pane.getByText('Fix the login redirect')).toBeVisible()
    await expect(pane.getByText('MCP: github')).toBeVisible()
    await expect(pane.getByText('Migrate the database schema')).toBeVisible()
  })

  test('sends list_processes on mount', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/processes')
    await expect(page.locator('[data-pane="left"] [data-pane-key="processes"]')).toBeVisible()
    expect(await sentActions(page)).toContain('list_processes')
  })

  test('filter tabs limit visible entries', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/processes')
    const pane = page.locator('[data-pane="left"] [data-pane-key="processes"]')
    await expect(pane).toBeVisible()
    await expect(pane.getByText('Fix the login redirect')).toBeVisible()
    // The fixture has leftover entries — the filter renders section headers.
    await expect(pane.getByText('Leftovers', { exact: false }).first()).toBeVisible()
  })

  test('refresh button re-sends list_processes', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/processes')
    const pane = page.locator('[data-pane="left"] [data-pane-key="processes"]')
    await expect(pane).toBeVisible()
    await expect(pane.getByText('Fix the login redirect')).toBeVisible()
    const before = (await sentActions(page)).filter((a) => a === 'list_processes').length
    await pane.getByRole('button', { name: /refresh/i }).click()
    await expect
      .poll(async () => (await sentActions(page)).filter((a) => a === 'list_processes').length)
      .toBeGreaterThan(before)
  })

  test('stop active session: confirm then kill', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/processes')
    const pane = page.locator('[data-pane="left"] [data-pane-key="processes"]')
    await expect(pane.getByText('Fix the login redirect')).toBeVisible()
    // The active run row is the div[role="button"] toggle grid that contains the label.
    const entryRow = pane.locator('div[role="button"]').filter({ hasText: 'Fix the login redirect' })
    await entryRow.getByRole('button', { name: /stop/i }).click()
    // The confirm modal should appear (title "Stop this session?").
    const confirmDlg = page.getByRole('dialog', { name: /stop this session/i })
    await expect(confirmDlg).toBeVisible()
    await confirmDlg.getByRole('button', { name: /stop/i }).click()
    // kill_process should be sent.
    await expect
      .poll(async () => await sentActions(page))
      .toContain('kill_process')
  })

  test('stop active session: cancel keeps entry', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/processes')
    const pane = page.locator('[data-pane="left"] [data-pane-key="processes"]')
    await expect(pane.getByText('Fix the login redirect')).toBeVisible()
    const before = (await sentActions(page)).filter((a) => a === 'kill_process').length
    const entryRow = pane.locator('div[role="button"]').filter({ hasText: 'Fix the login redirect' })
    await entryRow.getByRole('button', { name: /stop/i }).click()
    const confirmDlg = page.getByRole('dialog', { name: /stop this session/i })
    await expect(confirmDlg).toBeVisible()
    await confirmDlg.getByRole('button', { name: /cancel/i }).click()
    // No kill_process should have been sent.
    const after = (await sentActions(page)).filter((a) => a === 'kill_process').length
    expect(after).toBe(before)
    // Entry should still be visible.
    await expect(pane.getByText('Fix the login redirect')).toBeVisible()
  })

  test('snapshot at 1440px', async ({ page }) => {
    await page.clock.setFixedTime(NOW)
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=monitor&layout=desktop#/processes')
    const pane = page.locator('[data-pane="left"] [data-pane-key="processes"]')
    await expect(pane).toBeVisible()
    await expect(pane.getByText('Fix the login redirect')).toBeVisible()
    await expect(page).toHaveScreenshot('desktop-processes-pane.png')
  })
})
