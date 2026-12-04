// The web client's language (Settings → Language: follow the desktop, English,
// Tiếng Việt; per device) and Vietnamese text rendering off macOS.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

const DESKTOP = '/controller.html?fixture=default&layout=desktop'
const RUN = `${DESKTOP}#/p/proj-demo/run/run-alpha`
const SAMPLE = 'Tiếng Việt: ặ ữ ỡ ẳ ỗ ự ợ'

const settingsPane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="settings"]')
const lang = (page: Page) => page.evaluate(() => document.documentElement.lang)

test.describe('language', () => {
  test('defaults to English with an older Host and an English browser', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`${DESKTOP}#/settings`)
    await expect(settingsPane(page)).toBeVisible()
    expect(await lang(page)).toBe('en')
    await settingsPane(page).locator('[data-settings-section="language"]').click()
    await expect(page.locator('[data-language-option="host"]')).toHaveAttribute('aria-checked', 'true')
    await expect(page.locator('[data-language-option="host"]')).toHaveText('Same as desktop')
  })

  test('follows the desktop language the Host sends', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`${DESKTOP}&hostLocale=vi#/settings`)
    await expect(settingsPane(page).getByRole('heading', { name: 'Cài đặt' })).toBeVisible()
    expect(await lang(page)).toBe('vi')
    await settingsPane(page).locator('[data-settings-section="language"]').click()
    await expect(page.locator('[data-language-option="host"]')).toHaveText('Giống máy tính (Tiếng Việt)')
  })

  test('picking a language here wins over the desktop and is kept on this device', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`${DESKTOP}&hostLocale=vi#/settings`)
    await expect(settingsPane(page).getByRole('heading', { name: 'Cài đặt' })).toBeVisible()
    await settingsPane(page).locator('[data-settings-section="language"]').click()
    await page.locator('[data-language-option="en"]').click()
    await expect(settingsPane(page).getByRole('heading', { name: 'Settings' })).toBeVisible()
    expect(await lang(page)).toBe('en')

    await page.reload()
    await expect(settingsPane(page).getByRole('heading', { name: 'Settings' })).toBeVisible()
    await settingsPane(page).locator('[data-settings-section="language"]').click()
    await expect(page.locator('[data-language-option="en"]')).toHaveAttribute('aria-checked', 'true')

    await page.locator('[data-language-option="host"]').click()
    await expect(settingsPane(page).getByRole('heading', { name: 'Cài đặt' })).toBeVisible()
  })

  test.describe('a Vietnamese browser', () => {
    test.use({ locale: 'vi-VN' })
    test('is followed when the Host sends no language', async ({ page }) => {
      await prepare(page, { token: true })
      await page.goto(`${DESKTOP}#/settings`)
      await expect(settingsPane(page).getByRole('heading', { name: 'Cài đặt' })).toBeVisible()
    })
  })

  test.describe('phone', () => {
    test.use({ viewport: PHONE })
    test('Setting → Language switches the phone to Vietnamese', async ({ page }) => {
      await prepare(page, { token: true })
      await page.goto('/controller.html?fixture=default')
      await expect(page.getByRole('tab', { name: 'Inbox' })).toBeVisible()
      await page.getByRole('tab', { name: 'More' }).click()
      await page.getByRole('dialog').getByText('Setting').first().click()
      await page.locator('[data-settings-row="language"]').click()
      await page.locator('[data-language-option="vi"]').click()
      await expect(page.getByRole('tab', { name: 'Cần xử lý' })).toBeVisible()
      expect(await lang(page)).toBe('vi')
    })
  })
})

/** The fonts Chromium actually painted `selector`'s text with. */
async function paintedFonts(page: Page, selector: string): Promise<string[]> {
  const cdp = await page.context().newCDPSession(page)
  await cdp.send('DOM.enable')
  await cdp.send('CSS.enable')
  const { root } = await cdp.send('DOM.getDocument', { depth: -1 })
  const { nodeId } = await cdp.send('DOM.querySelector', { nodeId: root.nodeId, selector })
  const { fonts } = await cdp.send('CSS.getPlatformFontsForNode', { nodeId })
  await cdp.detach()
  return fonts.map((f) => f.familyName)
}

test.describe('Vietnamese text in the run view', () => {
  test.beforeEach(async ({ page }) => {
    await prepare(page, { token: true })
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(RUN)
    const reply = page.locator('[data-pane="left"] [data-pane-key="run"]').getByText('I found the problem').first()
    await expect(reply).toBeVisible()
    await reply.evaluate((el, text) => {
      const p = document.createElement('p')
      p.id = 'vi-sample'
      p.textContent = text
      el.after(p)
    }, SAMPLE)
  })

  test('macOS keeps the system font', async ({ page }) => {
    const family = await page.locator('#vi-sample').evaluate((el) => getComputedStyle(el).fontFamily)
    // BlinkMacSystemFont computes as "system-ui".
    expect(family.startsWith('-apple-system, "system-ui", "SF Pro Text"')).toBe(true)
    expect(await paintedFonts(page, '#vi-sample')).toHaveLength(1)
  })

  // Windows has none of the Apple families, so the stack resolves to its first
  // installed family. Emulated here: drop the Apple families from the live
  // stack, and stand in for Segoe UI with Arial. The CJK fallback's Hiragino
  // Sans plays Yu Gothic: both lack the Vietnamese letters (ặ, ữ, ế…).
  test('off macOS one font with Vietnamese renders the whole line', async ({ page }) => {
    const windowsStack = (stack: string) =>
      stack
        .split(',')
        .map((f) => f.trim())
        .filter((f) => !['-apple-system', 'BlinkMacSystemFont', '"system-ui"', '"SF Pro Text"'].includes(f))
        .join(', ')
    await page.addStyleTag({ content: '@font-face { font-family: "Segoe UI"; src: local("Arial"); }' })
    const live = await page.locator('#vi-sample').evaluate((el) => getComputedStyle(el).fontFamily)
    await page.locator('#vi-sample').evaluate((el, f) => (el.style.fontFamily = f), windowsStack(live))
    await page.evaluate(() => document.fonts.ready)
    expect(await paintedFonts(page, '#vi-sample')).toEqual(['Arial'])

    // The stack before the fix: the CJK font becomes the text font and each
    // Vietnamese letter falls back to another one — the mixed-font line.
    const before = '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Hiragino Sans", "Hiragino Kaku Gothic ProN", "Noto Sans JP", "Yu Gothic", sans-serif'
    await page.locator('#vi-sample').evaluate((el, f) => (el.style.fontFamily = f), windowsStack(before))
    expect((await paintedFonts(page, '#vi-sample')).length).toBeGreaterThan(1)
  })
})
