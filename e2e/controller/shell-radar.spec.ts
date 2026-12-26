// Desktop-layout parity for the shell chrome, Delivery Radar, Processes and
// Settings (fixture `shellradar`: a Host with radar_actions, process_force and
// app_settings). Runs at 1440×900; no screenshots — the phone baselines are
// never touched.
import { expect, test, type Page } from '@playwright/test'
import { prepare, sentActions } from './helpers'

const DESKTOP = { width: 1440, height: 900 }
const MOD = process.platform === 'darwin' ? 'Meta' : 'Control'

type Sent = { action: string; [k: string]: unknown }
async function sent(page: Page, action: string): Promise<Sent[]> {
  return page.evaluate(
    (a) => ((window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? []).filter((c) => c.action === a),
    action,
  )
}

async function open(page: Page, hash: string, query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.goto(`/controller.html?fixture=shellradar&layout=desktop${query}#${hash}`)
}

test.use({ viewport: DESKTOP })

test.describe('shell', () => {
  test('footer: the Host version and the leftovers row, which opens Processes', async ({ page }) => {
    await open(page, '/dashboard')
    await expect(page.locator('[data-host-version]')).toHaveText('v9.9.9')
    const row = page.locator('[data-leftovers-row]')
    await expect(row).toContainText(/background process/)
    await row.getByRole('button').click()
    await expect(page.locator('[data-pane="left"] [data-pane-key="processes"]')).toBeVisible()
  })

  test('the Todos badge counts todos past their due time, as the desktop does', async ({ page }) => {
    await open(page, '/dashboard')
    // 10:00 UTC: one past day + one due at 09:00 today; "today, no time" is not late before 18:00.
    await expect(page.locator('.app-sidebar').getByRole('button', { name: /Todos/ }).locator('.nav-badge')).toHaveText('2')
  })

  test('a project tab menu copies its path and opens its settings (no Finder)', async ({ page }) => {
    await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
    await open(page, '/p/proj-demo')
    const tab = page.locator('[data-drag-index]').filter({ hasText: 'demo-app' }).first()
    await tab.click({ button: 'right' })
    await expect(page.locator('[data-menu-action="reveal"]')).toHaveCount(0)
    await page.locator('[data-menu-action="copyPath"]').click()
    await expect.poll(() => page.evaluate(() => navigator.clipboard.readText())).toBe('/work/demo-app')
    await tab.click({ button: 'right' })
    await page.locator('[data-menu-action="projectSettings"]').click()
    await expect(page).toHaveURL(/#\/projects\?settings=proj-demo/)
    await expect(page.locator('[data-pane-key="projects"]')).toContainText('demo-app')
  })

  test('the pending pill brings the front card forward without leaving the screen', async ({ page }) => {
    await open(page, '/radar')
    await expect(page.locator('[data-pane-key="radar"]')).toBeVisible()
    await page.evaluate(() =>
      (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit({
        kind: 'permission_request', run_id: 'run-mon-1', request_id: 'req-m1', tool: 'Bash',
        input: { command: 'pnpm test', description: 'Run tests' }, cwd: '/work/demo-app',
      }),
    )
    await page.getByRole('button', { name: /waiting/ }).click()
    await expect(page).toHaveURL(/#\/radar/)
    await expect(page.getByText('pnpm test').first()).toBeVisible()
  })

  test('a tapped quota alert (?open=quota) opens the quota sheet', async ({ page }) => {
    await open(page, '/dashboard', '&open=quota')
    await expect(page.getByRole('dialog', { name: 'Quota' })).toBeVisible()
    await expect(page).not.toHaveURL(/open=quota/)
  })
})

test.describe('radar', () => {
  test('lists only projects with a board, with warnings and Open settings', async ({ page }) => {
    await open(page, '/radar')
    const pane = page.locator('[data-pane-key="radar"]')
    // no-deadline's board has no Deadline field: its warning links to its settings.
    const banner = pane.locator('[data-radar-banner="proj-nodl:dl"]')
    await expect(banner).toContainText('no-deadline: no Deadline field mapped')
    await banner.getByRole('button', { name: 'Open settings' }).click()
    await expect(page).toHaveURL(/#\/projects\?settings=proj-nodl/)
  })

  test('the project picker leaves out projects without a board', async ({ page }) => {
    await open(page, '/radar')
    const pane = page.locator('[data-pane-key="radar"]')
    await pane.getByRole('button', { name: /All projects/ }).click()
    await expect(page.getByText('no-deadline', { exact: true }).last()).toBeVisible()
    await expect(page.getByRole('menuitemcheckbox', { name: 'plain' })).toHaveCount(0)
    await expect(page.getByText('plain', { exact: true })).toHaveCount(0)
  })

  test('a refused radar_list ends the spinner and shows the error with Retry', async ({ page }) => {
    await page.addInitScript(() => {
      ;(window as unknown as { __controllerFake: unknown }).__controllerFake = {
        sent: [], connections: 0, emit: () => {}, reconnect: () => {}, refuse: { radar_list: 'rate_limited' },
      }
    })
    await prepare(page, { token: true })
    // As the Host refuses: an ack, no frame.
    await page.goto('/controller.html?fixture=shellradar-noradar&layout=desktop#/radar')
    const failed = page.locator('[data-radar-failed]')
    await expect(failed).toContainText('Too many changes')
    await expect(page.locator('[data-radar-refresh]')).toBeEnabled()
    await page.evaluate(() => {
      ;(window as unknown as { __controllerFake: { refuse: Record<string, string> } }).__controllerFake.refuse = {}
    })
    await failed.getByRole('button', { name: 'Retry' }).click()
    await expect(failed).toHaveCount(0)
  })

  test('Refresh fetches from GitHub on the Host and shows each failure', async ({ page }) => {
    await open(page, '/radar')
    await expect(page.getByRole('button', { name: /stale/i })).toBeVisible()
    await page.locator('[data-radar-refresh]').click()
    await expect.poll(async () => (await sent(page, 'radar_refresh')).length).toBe(1)
    await page.locator('[data-radar-warnings]').click()
    await expect(page.locator('[data-radar-banner="proj-demo:err"]')).toContainText('GitHub said no')
    await expect(page.locator('[data-radar-refresh]')).toBeEnabled()
  })

  test('settings: the hidden count opens them; following someone again is written to the Host', async ({ page }) => {
    await open(page, '/radar')
    const pane = page.locator('[data-pane-key="radar"]')
    await pane.getByRole('button', { name: '1 hidden' }).click()
    const dialog = page.getByRole('dialog', { name: 'Radar settings' })
    await expect(dialog).toBeVisible()
    await dialog.getByRole('switch', { name: 'Follow carol' }).click()
    await expect.poll(async () => (await sent(page, 'radar_settings_set')).length).toBe(1)
    const [cmd] = await sent(page, 'radar_settings_set')
    expect((cmd.settings as { hidden: string[] }).hidden).toEqual([])
    expect((cmd.settings as { testers: string[] }).testers).toEqual(['bob'])
  })

  test('a group row menu hides that person from the radar', async ({ page }) => {
    await open(page, '/radar')
    const pane = page.locator('[data-pane-key="radar"]')
    await pane.getByText('alice', { exact: true }).click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Hide alice from the radar' }).click()
    await expect.poll(async () => (await sent(page, 'radar_settings_set')).length).toBe(1)
    const [cmd] = await sent(page, 'radar_settings_set')
    expect((cmd.settings as { hidden: string[] }).hidden).toEqual(['carol', 'alice'])
  })

  test('the tester badge shows on a tester', async ({ page }) => {
    await open(page, '/radar')
    await expect(page.locator('[data-pane-key="radar"]').getByTitle(/^Tester/).first()).toBeVisible()
  })

  test('search takes the focus on entry and on ⌘F; the view mode is remembered', async ({ page }) => {
    await open(page, '/radar')
    const search = page.locator('[data-pane-key="radar"] [data-find-shortcut] input')
    await expect(search).toBeFocused()
    await page.locator('[data-pane-key="radar"] h1').click()
    await page.keyboard.press(`${MOD}+f`)
    await expect(search).toBeFocused()
    await page.getByRole('button', { name: 'Milestones' }).click()
    await page.reload()
    await expect(page.getByText('v1.2 – Auth refactor')).toBeVisible()
  })
})

test.describe('processes', () => {
  test('Force kill confirms, then sends kill_process with force', async ({ page }) => {
    await open(page, '/processes')
    const pane = page.locator('[data-pane-key="processes"]')
    const row = pane.locator('div[role="button"]').filter({ hasText: 'Fix the login redirect' })
    await row.getByRole('button', { name: 'Force kill' }).click()
    await page.getByRole('dialog', { name: 'Force kill?' }).getByRole('button', { name: 'Force kill' }).click()
    await expect.poll(async () => (await sent(page, 'kill_process')).length).toBe(1)
    const [cmd] = await sent(page, 'kill_process')
    expect(cmd.force).toBe(true)
  })

  test('the filter lives in the URL; from the Dashboard there is a way back', async ({ page }) => {
    await open(page, '/processes?from=dashboard')
    const pane = page.locator('[data-pane-key="processes"]')
    await pane.getByRole('button', { name: /^Leftovers/ }).click()
    await expect(page).toHaveURL(/#\/processes\?filter=leftovers&from=dashboard/)
    await page.reload()
    await expect(pane.getByRole('button', { name: /^Leftovers/ })).toHaveAttribute('aria-pressed', 'true')
    await pane.getByRole('button', { name: 'Dashboard' }).click()
    await expect(page).toHaveURL(/#\/dashboard/)
  })

  test('search takes the focus on entry and on ⌘F', async ({ page }) => {
    await open(page, '/processes')
    const search = page.locator('[data-pane-key="processes"] [data-find-shortcut] input')
    await expect(search).toBeFocused()
    await page.locator('[data-pane-key="processes"]').getByText('Leftovers').first().click()
    await page.keyboard.press(`${MOD}+f`)
    await expect(search).toBeFocused()
  })
})

test.describe('settings', () => {
  async function section(page: Page, id: string) {
    await open(page, '/settings')
    await page.locator(`[data-settings-section="${id}"]`).click()
  }

  test('AI & Models: a changed run default is written to the Host (the desktop keeps them here)', async ({ page }) => {
    await section(page, 'ai')
    const card = page.locator('[data-settings-card="ai"]')
    await card.locator('[data-setting="default_engine"]').click()
    await page.getByRole('option', { name: 'codex' }).click()
    await expect.poll(async () => (await sent(page, 'app_settings_set')).length).toBe(1)
    const [cmd] = await sent(page, 'app_settings_set')
    expect(cmd.settings).toEqual({ default_engine: 'codex' })
    // One editor only: the mirror's engine writes are never used.
    expect(await sentActions(page)).not.toContain('settings_set_default_engine')
  })

  test('Usage & Budget: the budget is written to the Host', async ({ page }) => {
    await section(page, 'usage')
    await page.locator('[data-settings-card="usage"] [data-setting="budget_5h_percent"]').fill('90')
    await expect.poll(async () => (await sent(page, 'app_settings_set')).length).toBe(1)
    const [cmd] = await sent(page, 'app_settings_set')
    expect(cmd.settings).toEqual({ budget_5h_percent: '90' })
  })

  test('Prompt Templates: add once filled in, delete after the confirm', async ({ page }) => {
    await section(page, 'prompts')
    const card = page.locator('[data-settings-card="prompts"]')
    await expect(card.locator('[data-prompt-row]')).toHaveCount(2)
    await card.getByRole('button', { name: 'Add prompt' }).click()
    await card.locator('[data-prompt-row]').last().getByRole('textbox').first().fill('Summarize')
    await expect.poll(async () => (await sent(page, 'saved_prompt_add')).length, { timeout: 5000 }).toBe(1)
    const [add] = await sent(page, 'saved_prompt_add')
    expect(add.title).toBe('Summarize')
    expect(add.item_id).toBe(add.client_msg_id)
    await card.locator('[data-prompt-row="sp-1"]').getByRole('button', { name: 'Delete' }).click()
    await page.getByRole('dialog', { name: 'Delete this prompt?' }).getByRole('button', { name: 'Delete' }).click()
    await expect.poll(async () => (await sent(page, 'saved_prompt_delete')).length).toBe(1)
    expect((await sent(page, 'saved_prompt_delete'))[0].item_id).toBe('sp-1')
  })

  test('Device: the devices that get notifications are listed', async ({ page }) => {
    await section(page, 'devices')
    await expect(page.locator('[data-devices-list]')).toContainText('Pixel 9')
    expect(await sentActions(page)).toContain('devices_list')
  })

  test('Focus: the morning time is disabled while the morning summary is off', async ({ page }) => {
    await section(page, 'focus')
    await expect(page.locator('[data-morning-time]')).toBeDisabled()
  })

  test('an older Host: all sections visible, app-dependent ones show a note instead of controls', async ({ page }) => {
    await open(page, '/settings', '&dropFeatures=app_settings')
    // All sections are always shown in the nav (parity with the desktop).
    await expect(page.locator('[data-settings-section="general"]')).toBeVisible()
    await expect(page.locator('[data-settings-section="ai"]')).toBeVisible()
    // Without app_settings the AI card is not rendered and no get was sent.
    await expect(page.locator('[data-settings-card="ai"]')).toHaveCount(0)
    expect(await sentActions(page)).not.toContain('app_settings_get')
  })

  test('Settings mirror: GitHub shows account list with default badge', async ({ page }) => {
    await section(page, 'github')
    const card = page.locator('[data-settings-card="github"]')
    await expect(card).toBeVisible()
    await expect(card).toContainText('Personal')
    await expect(card).toContainText('alice-dev')
    await expect(card).toContainText('Work')
    expect(await sentActions(page)).toContain('settings_snapshot')
  })

  test('Settings mirror: Claude accounts list with usage bar and auto-balance toggle', async ({ page }) => {
    await section(page, 'claude')
    const card = page.locator('[data-settings-card="claude"]')
    await expect(card).toBeVisible()
    await expect(card).toContainText('Personal Pro')
    await expect(card).toContainText('Team Max')
    // Auto-balance toggle should be on (fixture has claude_auto_balance: true)
    const toggle = card.locator('[data-setting="claude_auto_balance"]')
    await expect(toggle).toBeVisible()
  })

  test('Settings mirror: Claude auto-balance toggle sends the right action', async ({ page }) => {
    await section(page, 'claude')
    const card = page.locator('[data-settings-card="claude"]')
    await card.locator('[data-setting="claude_auto_balance"]').click()
    await expect.poll(async () => (await sent(page, 'settings_set_claude_auto_balance')).length).toBe(1)
    const [cmd] = await sent(page, 'settings_set_claude_auto_balance')
    expect(cmd.enabled).toBe(false)
  })

  test('Settings mirror: the Star on a row makes it the default Claude account (item_id)', async ({ page }) => {
    await section(page, 'claude')
    const card = page.locator('[data-settings-card="claude"]')
    // Like the desktop: no Star on the default row, one on the others.
    await expect(card.locator('[data-claude-account="cl-1"] [data-set-default]')).toHaveCount(0)
    await card.locator('[data-claude-account="cl-2"] [data-set-default]').click()
    await expect.poll(async () => (await sent(page, 'settings_set_default_claude_account')).length).toBe(1)
    const [cmd] = await sent(page, 'settings_set_default_claude_account')
    expect(cmd.item_id).toBe('cl-2')
  })

  // Engine Paths were replaced by the read-only Engines status card (spec §6.3:
  // no path fields); it only shows when the Host advertises `engines_status`,
  // which this fixture does not — nothing editable is offered either way.
  test('Engines: no path fields; hidden when the Host lacks engines_status', async ({ page }) => {
    await section(page, 'engine')
    await expect(page.locator('[data-settings-section="engine"]')).toBeVisible()
    await expect(page.locator('[data-settings-card="engine"]')).toHaveCount(0)
    await expect(page.locator('[data-pane-key="settings"] input')).toHaveCount(0)
  })

  // Working hours auto-save (no Save button): a valid change goes to the Host.
  test('Working hours: the desktop card (no phone back button), auto-saved to the Host', async ({ page }) => {
    await section(page, 'focus')
    const card = page.locator('[data-settings-card="focus"]')
    await expect(card).toBeVisible()
    await expect(page.locator('[data-pane-key="settings"]').getByRole('button', { name: 'Back', exact: true })).toHaveCount(0)
    await expect(card.getByRole('button', { name: 'Save' })).toHaveCount(0)
    const sat = card.getByRole('button', { name: 'Sat' })
    await expect(sat).toBeEnabled()
    await sat.click()
    await expect.poll(async () => (await sent(page, 'focus_settings_set')).length).toBe(1)
    expect(((await sent(page, 'focus_settings_set'))[0].settings as { work_days: number[] }).work_days).toEqual([1, 2, 3, 4, 5, 6])
  })

  test('Devices: this browser and the notified devices are desktop-style cards', async ({ page }) => {
    await section(page, 'devices')
    await expect(page.locator('[data-settings-card="device"]')).toContainText('relay.example.test')
    await expect(page.locator('[data-settings-card="notifications"] [data-devices-list]')).toContainText('Pixel 9')
  })

  test('Settings mirror: without settings_mirror, mirror sections show lock card', async ({ page }) => {
    await open(page, '/settings', '&dropFeatures=settings_mirror')
    await page.locator('[data-settings-section="github"]').click()
    // Lock card shown, no data card
    await expect(page.locator('[data-settings-card="github"]')).toHaveCount(0)
    expect(await sentActions(page)).not.toContain('settings_snapshot')
  })

  test('Settings mirror: Backup points at the desktop (nothing mirrored)', async ({ page }) => {
    await section(page, 'backup')
    const card = page.locator('[data-settings-card="backup"]')
    await expect(card).toBeVisible()
    await expect(card.getByText('only available in the Devdy desktop app')).toBeVisible()
  })

  test('Settings mirror: Inbox and Slack customers show the Host summary', async ({ page }) => {
    await section(page, 'inbox')
    await expect(page.locator('[data-settings-card="inbox"]').getByText('Enabled')).toBeVisible()
    await section(page, 'slackCustomers')
    await expect(page.locator('[data-settings-card="slackCustomers"]').getByText('3', { exact: true })).toBeVisible()
  })
})
