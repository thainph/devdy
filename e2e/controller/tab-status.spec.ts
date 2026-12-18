// The browser tab follows the Host's state on the desktop layout (title and a
// favicon badge); the phone layout keeps its fixed title.
import { expect, test } from '@playwright/test'
import { PHONE, prepare } from './helpers'

test('desktop: the tab title counts waiting prompts and the favicon gets a badge', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=default&layout=desktop#/projects')
  await expect(page.locator('.ctl-desktop-shell')).toBeVisible()
  // The default fixture has one prompt waiting.
  await expect(page).toHaveTitle(/^\(1\) Needs approval · \S+/)
  await expect
    .poll(() => page.evaluate(() => document.querySelector<HTMLLinkElement>('link[rel="icon"]')?.href ?? ''))
    .toMatch(/^data:image\/png/)
})

test('phone: the title stays fixed', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(PHONE)
  await page.goto('/controller.html?fixture=default')
  await page.waitForTimeout(500)
  await expect(page).toHaveTitle('Devdy Remote')
})
