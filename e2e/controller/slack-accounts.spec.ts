// The "Slack & Discord" name, the Slack / Discord settings sections and
// "Translate this thread" (host feature `slack_accounts`), in the desktop and
// the phone layouts, with and without the flag. Uses its own `slack-accounts`
// fixture: a translated Slack thread and a Discord thread with two messages
// that have no translation.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

const OLD_HOST = '&dropFeatures=slack_accounts'
const TRANSLATE = 'Translate this thread'

type Fake = {
  sent: Record<string, unknown>[]
  emit: (frame: unknown) => void
  refuse: Record<string, string>
}
const pane = (page: Page) => page.locator('[data-pane-key="slack"]')

async function sentOf(page: Page, action: string): Promise<Record<string, unknown>[]> {
  return page.evaluate(
    (a) => ((window as unknown as { __controllerFake?: Fake }).__controllerFake?.sent ?? []).filter((c) => c.action === a),
    action,
  )
}

async function openDesktop(page: Page, query = '', hash = '#/slack', width = 1440): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width, height: 900 })
  await page.goto(`/controller.html?fixture=slack-accounts&layout=desktop${query}${hash}`)
}

async function openSection(page: Page, id: string, query = ''): Promise<void> {
  await openDesktop(page, query, '#/settings')
  await page.locator(`[data-settings-section="${id}"]`).click()
}

async function openPhone(page: Page, query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize(PHONE)
  await page.addInitScript(() => localStorage.setItem('devdy.controller.tabbar', JSON.stringify(['slack'])))
  await page.goto(`/controller.html?fixture=slack-accounts${query}`)
  await page.locator('[data-tab="slack"]').first().click()
}

// ── Settings ─────────────────────────────────────────────────────────────────

test('settings: Slack lists the workspaces read-only, with the customers below', async ({ page }) => {
  await openSection(page, 'slack')
  const card = page.locator('[data-settings-card="slack"]')
  await expect(card).toContainText('acme.slack.com')
  await expect(card).toContainText('user token')
  await expect(card).toContainText('bot token')
  // A Host that does not say whose token it is: only that it works.
  await expect(card).toContainText('initech.slack.com · connected')
  await expect(card).toContainText('files:read, chat:write')
  await expect(card).toContainText('Not checked yet')
  await expect(card).toContainText('Workspaces are added and removed in the Devdy desktop app')
  // No token field, no Test / Remove, and no hint to type a token "here".
  await expect(card.locator('input[type="password"], input[type="text"]')).toHaveCount(0)
  await expect(card.getByRole('button')).toHaveCount(0)
  await expect(card).not.toContainText('new token here')
  await expect(page.locator('[data-settings-section="slackCustomers"]')).toHaveCount(0)
  await expect(page.locator('[data-settings-card="slackCustomers"]')).toBeVisible()
})

test('settings: no workspace yet (the Host leaves the list out) says so', async ({ page }) => {
  await openSection(page, 'slack')
  const card = page.locator('[data-settings-card="slack"]')
  await expect(card).toContainText('Acme')
  await page.evaluate(() => {
    ;(window as unknown as { __controllerFake: Fake }).__controllerFake.emit({ kind: 'settings_snapshot' })
  })
  await expect(card).toContainText('No workspace connected yet.')
  await expect(card).not.toContainText('Acme')
})

test('settings: the two auto-translate switches are saved under their own keys', async ({ page }) => {
  await openSection(page, 'slack')
  const slack = page.locator('[data-settings-card="slack"]').getByRole('switch')
  await expect(slack).toHaveAttribute('aria-checked', 'true')
  await slack.click()
  await expect(slack).toHaveAttribute('aria-checked', 'false')
  await expect.poll(async () => JSON.stringify((await sentOf(page, 'app_settings_set')).at(-1) ?? null)).toContain('"slackAutoTranslate":"false"')

  await page.locator('[data-settings-section="discord"]').click()
  const discord = page.locator('[data-settings-card="discord"]').getByRole('switch')
  await expect(discord).toHaveAttribute('aria-checked', 'false')
  await discord.click()
  await expect.poll(async () => JSON.stringify((await sentOf(page, 'app_settings_set')).at(-1) ?? null)).toContain('"discordAutoTranslate":"true"')
})

test('settings: an older Host keeps the Slack customers section only', async ({ page }) => {
  await openDesktop(page, OLD_HOST, '#/settings')
  await expect(page.locator('[data-settings-group="chat"] [data-settings-section]')).toHaveText(['Slack customers', /^Google/, /^Inbox API/])
  await expect(page.locator('[data-settings-group="app"] [data-settings-section]').last()).toHaveText('Layout')
  await expect(page.locator('[data-settings-section="slack"], [data-settings-section="discord"]')).toHaveCount(0)
})

// ── Translate one thread ─────────────────────────────────────────────────────

test('desktop: the header translates a thread with untranslated messages', async ({ page }) => {
  await openDesktop(page)
  const p = pane(page)
  await p.getByRole('button', { name: /Prod issue/ }).click()
  await expect(p.locator('textarea').first()).toBeVisible()
  await expect(p.getByRole('button', { name: TRANSLATE })).toHaveCount(0)

  await p.getByRole('button', { name: /Login broken/ }).click()
  await expect(p.getByText('Not translated')).toHaveCount(0)
  await p.getByRole('button', { name: TRANSLATE }).click()
  await expect.poll(async () => (await sentOf(page, 'slack_translate_thread')).map((c) => c.item_id)).toEqual(['discord-1'])
})

test('desktop: a refused translation says why', async ({ page }) => {
  await openDesktop(page)
  const row = pane(page).getByRole('button', { name: /Login broken/ })
  await expect(row).toBeVisible()
  await page.evaluate(() => {
    ;(window as unknown as { __controllerFake: Fake }).__controllerFake.refuse.slack_translate_thread = 'rate_limited'
  })
  await row.click()
  await pane(page).getByRole('button', { name: TRANSLATE }).click()
  await expect(page.getByText(/rate-limiting/).first()).toBeVisible()
})

for (const old of [false, true]) {
  test(`desktop: Retry after a failed translation ${old ? 'refreshes on an older Host' : 'translates again'}`, async ({ page }) => {
    await openDesktop(page, old ? OLD_HOST : '')
    await pane(page).getByRole('button', { name: /Login broken/ }).click()
    await expect(pane(page).getByText('Looking into it').last()).toBeVisible()
    await page.evaluate(() => {
      const fake = (window as unknown as { __controllerFake: Fake }).__controllerFake
      const base = { id: 'discord-1', title: 'Login broken after update', provider: 'discord', untranslated_count: 2 }
      fake.emit({
        kind: 'slack_thread_detail',
        thread: {
          ...base, fetch_status: 'error', fetch_error_code: 'translate_failed', users: {}, channels: {},
          messages: [{ ts: '900000000000000010', author_name: 'maria', text: 'Cannot log in', posted_at: '2026-05-31T07:00:00Z', translate_status: 'error' }],
        },
      })
    })
    await pane(page).getByRole('button', { name: 'Retry' }).click()
    const [asked, other] = old ? ['slack_thread_refresh', 'slack_translate_thread'] : ['slack_translate_thread', 'slack_thread_refresh']
    await expect.poll(async () => (await sentOf(page, asked)).map((c) => c.item_id)).toEqual(['discord-1'])
    expect(await sentOf(page, other)).toHaveLength(0)
  })
}

test('desktop: an older Host offers no translate button', async ({ page }) => {
  await openDesktop(page, OLD_HOST)
  await pane(page).getByRole('button', { name: /Login broken/ }).click()
  await expect(pane(page).getByText('Looking into it').last()).toBeVisible()
  await expect(pane(page).getByRole('button', { name: TRANSLATE })).toHaveCount(0)
})

for (const old of [false, true]) {
  test(`phone: the thread menu ${old ? 'has no translate row on an older Host' : 'translates the thread'}`, async ({ page }) => {
    await openPhone(page, old ? OLD_HOST : '')
    await page.getByRole('button', { name: /Login broken/ }).click()
    await page.getByRole('button', { name: 'Thread actions' }).click()
    const rowButton = page.getByRole('button', { name: TRANSLATE })
    if (old) {
      await expect(page.getByRole('button', { name: /Translate .*again/i })).toBeVisible()
      await expect(rowButton).toHaveCount(0)
      return
    }
    await rowButton.click()
    await expect.poll(async () => (await sentOf(page, 'slack_translate_thread')).map((c) => c.item_id)).toEqual(['discord-1'])
  })
}

// ── The name fits ────────────────────────────────────────────────────────────

for (const locale of ['en-US', 'vi-VN']) {
  test.describe(locale, () => {
    test.use({ locale })
    async function uncut(page: Page, scope: string) {
      const label = page.locator(scope).getByText('Slack & Discord', { exact: true }).first()
      await expect(label).toBeVisible()
      expect(await label.evaluate((el) => el.scrollWidth <= el.clientWidth + 1 || getComputedStyle(el).display === 'inline'), scope).toBe(true)
      return label
    }

    test('the name "Slack & Discord" is not cut in the desktop layout', async ({ page }) => {
      await openDesktop(page, '', '#/slack', 1024)
      await uncut(page, '[data-pane-key="slack"]')
      await uncut(page, 'aside')
    })

    test('the name "Slack & Discord" stays inside its phone tab, on one line', async ({ page }) => {
      await openPhone(page)
      const label = (await (await uncut(page, '[data-tab="slack"]')).boundingBox())!
      const tab = (await page.locator('[data-tab="slack"]').boundingBox())!
      expect(label.x).toBeGreaterThanOrEqual(tab.x)
      expect(label.x + label.width).toBeLessThanOrEqual(tab.x + tab.width)
      expect(label.height).toBeLessThan(20)
    })
  })
}
