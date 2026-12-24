// Power-loss recovery on the web client (host feature `run_recovery`), both
// layouts, over the fake Host. Fixture: fixtures/recovery.json — the
// run-fetch Host plus `run_recovery`, with a solo session and a conductor whose
// two workers (one without a saved session) were interrupted.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare, sentActions } from './helpers'

const DESKTOP = '/controller.html?fixture=recovery&layout=desktop#/p/proj-demo/run/run-alpha'
const PHONE_URL = '/controller.html?fixture=recovery'

type Sent = { action: string; run_ids?: string[]; client_msg_id?: string }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}
async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f), frame)
}

const banner = (page: Page) => page.locator('.web-interrupted-banner')
const dialog = (page: Page) => page.getByRole('dialog', { name: /interrupted/i })
const row = (page: Page, id: string) => page.locator(`.interrupted-runs [data-run-id="${id}"]`)

test.describe('desktop layout', () => {
  test.use({ viewport: { width: 1440, height: 900 } })

  test('the banner lists the interrupted sessions by project, a conductor with its workers', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(DESKTOP)
    await expect(banner(page)).toContainText('4 sessions were interrupted')
    expect(await sentActions(page)).toContain('interrupted_runs_list')

    await banner(page).click()
    const d = dialog(page)
    await expect(d).toBeVisible()
    await expect(d).toContainText('website')
    await expect(d).toContainText('demo-app')
    await expect(row(page, 'run-solo')).toContainText('3 changed · 1 untracked')
    await expect(row(page, 'run-cond')).toContainText('2 workers')
    await expect(row(page, 'run-cond')).toContainText('auth-refactor')
    await expect(row(page, 'run-w2')).toContainText('no saved session')
    // Resumable ones start ticked; a ticked conductor locks its workers.
    await expect(row(page, 'run-solo').getByRole('checkbox').first()).toHaveAttribute('aria-checked', 'true')
    await expect(row(page, 'run-w1').getByRole('checkbox')).toBeDisabled()
  })

  test('Resume all sends one idempotent command and reports what did not resume as codes', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(DESKTOP)
    await banner(page).click()
    await dialog(page).getByRole('button', { name: 'Resume all' }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'interrupted_runs_resume')).toMatchObject({
      run_ids: ['run-solo', 'run-cond'],
      client_msg_id: expect.any(String),
    })
    // run-solo failed (`worktree_missing`) and run-w2 has no session: the
    // dialog stays open with them, and the failure reads in words.
    await expect(page.getByText(/2 could not be resumed: its worktree is gone/)).toBeVisible()
    await expect(row(page, 'run-cond')).toHaveCount(0)
    await expect(row(page, 'run-solo')).toBeVisible()
  })

  test('Dismiss sends the selection; a live push from the Host refreshes the banner', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(DESKTOP)
    await banner(page).click()
    // Untick the conductor: only the solo session stays selected.
    await row(page, 'run-cond').getByRole('checkbox').first().click()
    await dialog(page).getByRole('button', { name: 'Dismiss', exact: true }).click()
    await expect.poll(async () => (await sent(page)).find((c) => c.action === 'interrupted_runs_dismiss')).toMatchObject({
      run_ids: ['run-solo'],
      client_msg_id: expect.any(String),
    })
    await expect(row(page, 'run-solo')).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(banner(page)).toContainText('3 sessions were interrupted')
    // The Host pushes the set after a resume on the desktop: now empty.
    await emit(page, { kind: 'interrupted_runs', runs: [] })
    await expect(banner(page)).toHaveCount(0)
  })

  test('an older Host without run_recovery shows nothing and is never asked', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(DESKTOP.replace('fixture=recovery', 'fixture=recovery&dropFeatures=run_recovery'))
    await expect(page.locator('[data-pane="left"] .run-history')).toBeVisible()
    await expect(banner(page)).toHaveCount(0)
    expect(await sentActions(page)).not.toContain('interrupted_runs_list')
  })
})

test.describe('phone layout', () => {
  test.use({ viewport: PHONE })

  test('the banner opens the recovery list in a sheet', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(PHONE_URL)
    await expect(banner(page)).toContainText('4 sessions were interrupted')
    await banner(page).click()
    const sheet = page.getByRole('dialog', { name: /interrupted/i })
    await expect(sheet).toBeVisible()
    await expect(row(page, 'run-cond')).toContainText('Refactor the auth flow')
    await expect(sheet.getByRole('button', { name: 'Resume selected' })).toBeEnabled()
    await expect(page).toHaveScreenshot('recovery-phone-sheet.png')
    await sheet.getByRole('button', { name: 'Decide later' }).click()
    await expect(sheet).toBeHidden()
    await expect(banner(page)).toBeVisible()
  })
})
