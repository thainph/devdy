// The web client's language (Settings → Language: follow the desktop, English,
// Tiếng Việt; per device) and Vietnamese text rendering off macOS.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

const DESKTOP = '/controller.html?fixture=default&layout=desktop'
const RUN = `${DESKTOP}#/p/proj-demo/run/run-alpha`
const SAMPLE = 'Tiếng Việt: ặ ữ ỡ ẳ ỗ ự ợ'

const settingsPane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="settings"]')
/** The desktop layout's language select (Settings → General), like the desktop's. */
const languageSelect = (page: Page) => settingsPane(page).locator('[data-setting="language"]')
async function pickLanguage(page: Page, name: string | RegExp): Promise<void> {
  await languageSelect(page).click()
  await page.getByRole('option', { name }).click()
}
/** `<html lang>` (set once the language's messages are in); retried. */
const expectLang = (page: Page, lang: string) => expect(page.locator('html')).toHaveAttribute('lang', lang)

test.describe('language', () => {
  test('defaults to English with an older Host and an English browser', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`${DESKTOP}#/settings`)
    await expect(settingsPane(page)).toBeVisible()
    await expectLang(page, 'en')
    await settingsPane(page).locator('[data-settings-section="general"]').click()
    await expect(languageSelect(page)).toHaveText(/Same as desktop/)
  })

  test('follows the desktop language the Host sends', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`${DESKTOP}&hostLocale=vi#/settings`)
    await expect(settingsPane(page).getByRole('heading', { name: 'Cài đặt' })).toBeVisible()
    await expectLang(page, 'vi')
    await settingsPane(page).locator('[data-settings-section="general"]').click()
    await expect(languageSelect(page)).toHaveText(/Giống máy tính \(Tiếng Việt\)/)
  })

  test('picking a language here wins over the desktop and is kept on this device', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`${DESKTOP}&hostLocale=vi#/settings`)
    await expect(settingsPane(page).getByRole('heading', { name: 'Cài đặt' })).toBeVisible()
    await settingsPane(page).locator('[data-settings-section="general"]').click()
    await pickLanguage(page, 'English')
    await expect(settingsPane(page).getByRole('heading', { name: 'Settings' })).toBeVisible()
    await expectLang(page, 'en')

    await page.reload()
    await expect(settingsPane(page).getByRole('heading', { name: 'Settings' })).toBeVisible()
    await settingsPane(page).locator('[data-settings-section="general"]').click()
    await expect(languageSelect(page)).toHaveText(/English/)

    await pickLanguage(page, /Same as desktop/)
    await expect(settingsPane(page).getByRole('heading', { name: 'Cài đặt' })).toBeVisible()
  })

  test.describe('a Vietnamese browser', () => {
    test.use({ locale: 'vi-VN' })
    test('is followed when the Host sends no language', async ({ page }) => {
      await prepare(page, { token: true })
      // The desktop layout's own strings (nav.*) arrive in a later batch. Hold
      // that batch back until Vietnamese already shows, so it always lands
      // late: what is on screen must still switch.
      let release!: () => void
      const held = new Promise<void>((resolve) => (release = resolve))
      await page.route('**/locales/vi/nav.json*', async (route) => {
        await held
        await route.continue()
      })
      await page.goto(`${DESKTOP}#/settings`)
      await expectLang(page, 'vi')
      await expect(settingsPane(page).getByRole('heading', { name: 'Settings' })).toBeVisible()
      release()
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
      await expectLang(page, 'vi')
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

/** A fresh line of SAMPLE right after the run's reply, in `fontFamily` (the
 * inherited stack when null), laid out before it is returned. A new element
 * per stack: restyling one in place can leave CDP reporting the old shaping. */
async function addSample(page: Page, id: string, fontFamily: string | null): Promise<string> {
  const reply = page.locator('[data-pane="left"] [data-pane-key="run"]').getByText('I found the problem').first()
  await reply.evaluate(
    (el, [sampleId, text, family]) => {
      const p = document.createElement('p')
      p.id = sampleId!
      p.textContent = text!
      if (family) p.style.fontFamily = family
      el.after(p)
      void p.getBoundingClientRect() // force layout
    },
    [id, SAMPLE, fontFamily] as const,
  )
  return `#${id}`
}

test.describe('Vietnamese text in the run view', () => {
  test.beforeEach(async ({ page }) => {
    await prepare(page, { token: true })
    await page.setViewportSize({ width: 1440, height: 900 })
    await page.goto(RUN)
    await expect(
      page.locator('[data-pane="left"] [data-pane-key="run"]').getByText('I found the problem').first(),
    ).toBeVisible()
  })

  test('macOS keeps the system font', async ({ page }) => {
    const sample = await addSample(page, 'vi-sample', null)
    const family = await page.locator(sample).evaluate((el) => getComputedStyle(el).fontFamily)
    // BlinkMacSystemFont computes as "system-ui".
    expect(family.startsWith('-apple-system, "system-ui", "SF Pro Text"')).toBe(true)
    await expect.poll(() => paintedFonts(page, sample)).toHaveLength(1)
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
    // Wait for the stand-in face itself (a local() face loads asynchronously).
    await page.evaluate(async (text) => {
      const faces = await document.fonts.load('16px "Segoe UI"', text)
      if (!faces.length) throw new Error('the "Segoe UI" stand-in did not load')
    }, SAMPLE)
    const live = await page.locator('body').evaluate((el) => getComputedStyle(el).fontFamily)
    const fixed = await addSample(page, 'vi-sample-fixed', windowsStack(live))
    await expect.poll(() => paintedFonts(page, fixed)).toEqual(['Arial'])

    // The stack before the fix: the CJK font becomes the text font and each
    // Vietnamese letter falls back to another one — the mixed-font line.
    const before = '-apple-system, BlinkMacSystemFont, "SF Pro Text", "Hiragino Sans", "Hiragino Kaku Gothic ProN", "Noto Sans JP", "Yu Gothic", sans-serif'
    const broken = await addSample(page, 'vi-sample-before', windowsStack(before))
    await expect.poll(async () => (await paintedFonts(page, broken)).length).toBeGreaterThan(1)
  })
})
