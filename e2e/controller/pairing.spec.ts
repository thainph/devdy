// Pairing links and reconnects in both layouts: the desktop layout must leave a
// pairing link in the hash for the session's boot, and every accepted gate
// re-pulls the same lists whichever layout is on screen.
import { expect, test, type Page } from '@playwright/test'
import { LINK, prepare } from './helpers'

const WIDE = { width: 1440, height: 900 }

function linkHash(overrides: Partial<typeof LINK> = {}): string {
  return new URLSearchParams({ ...LINK, ...overrides }).toString()
}

async function sent(page: Page): Promise<{ action: string; run_id?: string }[]> {
  return page.evaluate(
    () => (window as unknown as { __controllerFake?: { sent: { action: string; run_id?: string }[] } }).__controllerFake?.sent ?? [],
  )
}

async function reconnectAndCollect(page: Page): Promise<{ action: string; run_id?: string }[]> {
  const before = (await sent(page)).length
  await page.evaluate(() => (window as unknown as { __controllerFake: { reconnect: () => void } }).__controllerFake.reconnect())
  await expect.poll(async () => (await sent(page)).slice(before).map((c) => c.action)).toContain('mentions_list')
  return (await sent(page)).slice(before)
}

const REPULL = ['list_runs', 'list_projects', 'list_pending', 'todo_list', 'pr_inbox_list', 'mentions_list']

test.describe('desktop layout @ 1440', () => {
  test.use({ viewport: WIDE })

  test('a QR deep link reaches the OTP screen and pairs', async ({ page }) => {
    await prepare(page)
    await page.goto(`/controller.html?fixture=default&layout=desktop#${linkHash()}`)
    const otp = page.locator('input').first()
    await expect(otp).toBeVisible()
    // The pairing link is still in the address (not rewritten to a route).
    expect(page.url()).toContain('rendezvous_code=fake-rendezvous')
    await otp.fill('123456')
    await page.keyboard.press('Enter')
    await expect(page.locator('.ctl-desktop-shell')).toBeVisible()
    // Lands on the link's run.
    await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
  })

  test('a code entered before the connection is ready still pairs', async ({ page }) => {
    await prepare(page)
    // Hold the fixture back (as a loaded dev server does) until the code is in:
    // the connection must keep the code, like the real one before the Host's offer.
    let release!: () => void
    const held = new Promise<void>((resolve) => (release = resolve))
    await page.route(/\/e2e\/controller\/fixtures\/default\.json/, async (route) => {
      await held
      await route.continue()
    })
    await page.goto(`/controller.html?fixture=default&layout=desktop#${linkHash()}`)
    const otp = page.locator('input').first()
    await otp.fill('123456')
    await page.keyboard.press('Enter')
    release()
    await expect(page.locator('.ctl-desktop-shell')).toBeVisible()
  })

  test("another Host's link wins over a stored token", async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`/controller.html?fixture=default&layout=desktop#${linkHash({ host_fingerprint: 'ef'.repeat(32) })}`)
    await expect(page.locator('input').first()).toBeVisible()
    await expect(page.locator('.ctl-desktop-shell')).toHaveCount(0)
    expect(await page.evaluate(() => localStorage.getItem('devdy.controller.session.v1'))).toBeNull()
  })

  test('a reconnect re-pulls the lists and re-opens the sessions on screen', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=default&layout=desktop#/p/proj-demo/run/run-beta')
    await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
    await expect.poll(async () => (await sent(page)).map((c) => c.action)).toContain('mentions_list')
    const after = await reconnectAndCollect(page)
    expect(after.map((c) => c.action)).toEqual(expect.arrayContaining(REPULL))
    expect(after).toContainEqual(expect.objectContaining({ action: 'open_run', run_id: 'run-beta' }))
  })
})

test.describe('phone layout', () => {
  test.use({ viewport: { width: 390, height: 844 } })

  test('a reconnect re-pulls the lists and re-opens the session on screen', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=default')
    await page.getByText('Add pagination to the orders API').first().click()
    await expect.poll(async () => (await sent(page)).map((c) => `${c.action}:${c.run_id ?? ''}`)).toContain('open_run:run-beta')
    const after = await reconnectAndCollect(page)
    expect(after.map((c) => c.action)).toEqual(expect.arrayContaining(REPULL))
    expect(after).toContainEqual(expect.objectContaining({ action: 'open_run', run_id: 'run-beta' }))
  })

  test("a reconnect does not re-open the link's run (the gate covers it)", async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=default')
    await page.getByText('Fix the login redirect').first().click()
    await expect(page.getByText('I found the problem').first()).toBeVisible()
    const after = await reconnectAndCollect(page)
    expect(after.filter((c) => c.action === 'open_run')).toEqual([])
  })
})
