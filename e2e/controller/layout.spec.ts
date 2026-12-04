// The 1024px layout switch (remote-desktop plan §1.6): one session, one
// connection, whichever layout is on screen.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

async function connections(page: Page): Promise<number> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { connections: number } }).__controllerFake?.connections ?? 0)
}

const inbox = (page: Page) => page.getByText('Add pagination to the orders API').first()
const shell = (page: Page) => page.locator('.ctl-desktop-shell')

test('crossing 1024px swaps the layout and keeps the one connection', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1023, height: 800 })
  await page.goto('/controller.html?fixture=default')
  await expect(inbox(page)).toBeVisible()
  await expect(page.locator('html')).toHaveClass(/ctl-phone/)
  expect(await connections(page)).toBe(1)

  await page.setViewportSize({ width: 1024, height: 800 })
  await expect(shell(page)).toBeVisible()
  await expect(page.locator('html')).toHaveClass(/ctl-desktop/)
  await expect(page.locator('[data-pane="left"] [data-pane-key="dashboard"]')).toBeVisible()
  // The dashboard pane renders stat tiles.
  await expect(page.getByRole('heading', { name: 'Running' }).first()).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#/dashboard')

  await page.setViewportSize(PHONE)
  await expect(inbox(page)).toBeVisible()
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(shell(page)).toBeVisible()
  expect(await connections(page)).toBe(1)
})

test("switching to the desktop layout drops the phone's Back layers", async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(PHONE)
  await page.goto('/controller.html?fixture=default')
  await page.getByText('Fix the login redirect').first().click()
  await expect(page.getByText('I found the problem').first()).toBeVisible()
  expect(await page.evaluate(() => (history.state as { navLayer?: string } | null)?.navLayer)).toBe('run')
  await page.setViewportSize({ width: 1440, height: 900 })
  await expect(shell(page)).toBeVisible()
  await expect.poll(() => page.evaluate(() => (history.state as { navLayer?: string } | null)?.navLayer ?? null)).toBeNull()
})

test('auto default: a wide window shows the desktop layout', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=default')
  await expect(shell(page)).toBeVisible()
  await expect(page.locator('html')).toHaveClass(/ctl-desktop/)
})

test('?layout=phone forces phone on a wide window', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=default&layout=phone')
  await expect(inbox(page)).toBeVisible()
  await expect(shell(page)).toHaveCount(0)
})

test('a deep link opens its pane, Back returns to the previous one', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=default&layout=desktop#/p/proj-demo/run/run-alpha')
  await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
  await page.evaluate(() => {
    window.location.hash = '#/pr-inbox'
  })
  await expect(page.locator('[data-pane="left"] [data-pane-key="prInbox"]')).toBeVisible()
  await page.goBack()
  await expect(page.locator('[data-pane="left"] [data-pane-key="run"]')).toBeVisible()
  const tabs = await page.evaluate(() => localStorage.getItem('devdy.workspaceTabs'))
  expect(tabs).toContain('proj-demo')
})
