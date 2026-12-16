// Discord threads on the web (host feature `discord_threads`), read-only, in
// the desktop and the phone layouts, with and without the flag. Uses its own
// `discord` fixture: one Slack thread, one Discord thread, and one Discord
// thread whose row says no `provider` (read off its URL) and has no token.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

const OLD_HOST = '&dropFeatures=discord_threads'
const DISCORD_LINK = 'https://discord.com/channels/900000000000000001/900000000000000002'
const SLACK_LINK = 'https://acme.slack.com/archives/C01234567/p1748679600000001'

const pane = (page: Page) => page.locator('[data-pane-key="slack"]')
const row = (page: Page, title: RegExp) => page.getByRole('button', { name: title })

async function sentOf(page: Page, action: string): Promise<Record<string, unknown>[]> {
  return page.evaluate(
    (a) =>
      ((window as unknown as { __controllerFake?: { sent: Record<string, unknown>[] } }).__controllerFake?.sent ?? []).filter(
        (c) => c.action === a,
      ),
    action,
  )
}

async function refuse(page: Page, action: string, reason: string): Promise<void> {
  await page.evaluate(([a, r]) => {
    if (window.__controllerFake) window.__controllerFake.refuse[a] = r
  }, [action, reason] as const)
}

async function openDesktop(page: Page, query = '', hash = '#/slack'): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=discord&layout=desktop${query}${hash}`)
  await expect(pane(page).getByRole('button', { name: /Prod issue/ })).toBeVisible()
}

async function openPhone(page: Page, query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize(PHONE)
  // Keep the Slack tab on the bar, whatever the default tabs are.
  await page.addInitScript(() => localStorage.setItem('devdy.controller.tabbar', JSON.stringify(['slack'])))
  await page.goto(`/controller.html?fixture=discord${query}`)
  await page.locator('[data-tab="slack"]').first().click()
  await expect(row(page, /Prod issue/)).toBeVisible()
}

// ── Desktop layout ───────────────────────────────────────────────────────────

test('desktop: a Discord thread is read-only and opens in Discord', async ({ page }) => {
  await openDesktop(page)
  await pane(page).getByRole('button', { name: /Login broken after update/ }).click()
  await expect(pane(page).getByText('Looking into it').last()).toBeVisible()
  await expect(pane(page).getByText('Replying to Discord threads is not supported yet.')).toBeVisible()
  await expect(pane(page).locator('textarea')).toHaveCount(0)
  await expect(pane(page).getByRole('button', { name: 'Open in Discord' }).first()).toBeVisible()
  await expect(pane(page).getByRole('button', { name: 'Open in Slack' })).toHaveCount(0)

  await pane(page).getByRole('button', { name: /Prod issue/ }).click()
  await expect(pane(page).locator('textarea').first()).toBeVisible()
})

test('desktop: the source filter narrows the list', async ({ page }) => {
  await openDesktop(page)
  await pane(page).getByRole('button', { name: 'Filter', exact: false }).first().click()
  await page.getByRole('menuitemradio', { name: 'Discord' }).or(page.getByRole('button', { name: 'Discord', exact: true })).first().click()
  await expect(pane(page).getByRole('button', { name: /Login broken/ })).toBeVisible()
  await expect(pane(page).getByRole('button', { name: /Private beta/ })).toBeVisible()
  await expect(pane(page).getByRole('button', { name: /Prod issue/ })).toHaveCount(0)
})

test('desktop: no bot token says to enter it in the desktop app, without a Settings button', async ({ page }) => {
  await openDesktop(page)
  await pane(page).getByRole('button', { name: /Private beta feedback/ }).click()
  await expect(pane(page).getByText(/Enter it in the Devdy desktop app/)).toBeVisible()
  await expect(page.getByRole('button', { name: /Discord settings/ })).toHaveCount(0)
})

test('desktop: the add dialog takes a Discord link and words a refusal for Discord', async ({ page }) => {
  await openDesktop(page, '', '#/slack?add=1')
  const dialog = page.getByRole('dialog')
  const link = dialog.locator('input').first()
  await link.fill(SLACK_LINK)
  await expect(dialog.getByText(/Enter it in the Devdy desktop app/)).toHaveCount(0)
  await link.fill(DISCORD_LINK)
  await expect(dialog.getByText(/Enter it in the Devdy desktop app/)).toBeVisible()
  await expect(dialog.getByRole('button', { name: /Discord settings/ })).toHaveCount(0)
  await refuse(page, 'slack_thread_add', 'not_a_thread')
  await link.press('Enter')
  await expect(dialog.getByText(/points to a channel, not a thread/)).toBeVisible()
  expect((await sentOf(page, 'slack_thread_add'))[0]).toMatchObject({ text: DISCORD_LINK })
})

test('desktop, older Host: Discord links are refused, a Discord thread still has no reply box', async ({ page }) => {
  await openDesktop(page, OLD_HOST, '#/slack?add=1')
  const dialog = page.getByRole('dialog')
  await dialog.locator('input').first().fill(DISCORD_LINK)
  await dialog.locator('input').first().press('Enter')
  await expect(dialog.getByText(/Invalid link\. Expected https:\/\/<workspace>\.slack\.com/)).toBeVisible()
  await expect(dialog.getByText(/Discord/)).toHaveCount(0)
  expect(await sentOf(page, 'slack_thread_add')).toHaveLength(0)
  await page.keyboard.press('Escape')
  await pane(page).getByRole('button', { name: /Login broken after update/ }).click()
  await expect(pane(page).getByText('Looking into it').last()).toBeVisible()
  await expect(pane(page).locator('textarea')).toHaveCount(0)
})

// ── Phone layout ─────────────────────────────────────────────────────────────

test('phone: Discord rows and threads are labelled, the reply box gives way to a line', async ({ page }) => {
  await openPhone(page)
  await expect(page.getByText('Discord · #support · Guild One')).toBeVisible()
  await expect(page.getByText('Discord · #beta · Guild One')).toBeVisible()
  await expect(page.getByText('#eng-incidents · Acme', { exact: true })).toBeVisible()

  await row(page, /Login broken after update/).click()
  await expect(page.getByText('Replying to Discord threads is not supported yet.')).toBeVisible()
  await expect(page.getByText('via bot')).toBeVisible()
  await expect(page.getByPlaceholder(/reply/i)).toHaveCount(0)
  await expect(page.getByRole('button', { name: 'Open error.log in Discord' })).toBeVisible()
  await page.getByRole('button', { name: 'Thread actions' }).click()
  await expect(page.getByRole('button', { name: 'Open in Discord' })).toBeVisible()
  await expect(page.getByRole('button', { name: 'Open in Slack' })).toHaveCount(0)
})

test('phone: a thread without a bot token says where to enter it', async ({ page }) => {
  await openPhone(page)
  await row(page, /Private beta feedback/).click()
  await expect(page.getByText(/Enter it in the Devdy desktop app/)).toBeVisible()
})

test('phone: a Slack thread keeps its reply box and wording', async ({ page }) => {
  await openPhone(page)
  await row(page, /Prod issue/).click()
  await expect(page.locator('textarea')).toBeVisible()
  await expect(page.getByText(/Discord/)).toHaveCount(0)
})

test('phone: the add sheet takes a Discord link', async ({ page }) => {
  await openPhone(page)
  await page.getByRole('button', { name: 'Add a thread by link' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'No project' }).click()
  const input = page.getByPlaceholder('Slack or Discord thread link')
  await input.fill(SLACK_LINK)
  await expect(page.getByText(/No Discord bot token yet/)).toHaveCount(0)
  await input.fill(DISCORD_LINK)
  await expect(page.getByText(/No Discord bot token yet/)).toBeVisible()
  await input.press('Enter')
  await expect.poll(() => sentOf(page, 'slack_thread_add')).toHaveLength(1)
})

test('phone, older Host: the add sheet is Slack-only, a Discord thread still has no reply box', async ({ page }) => {
  await openPhone(page, OLD_HOST)
  await page.getByRole('button', { name: 'Add a thread by link' }).click()
  await page.getByRole('dialog').getByRole('button', { name: 'No project' }).click()
  await expect(page.getByPlaceholder('Slack or Discord thread link')).toHaveCount(0)
  await page.getByRole('dialog').locator('input').fill(DISCORD_LINK)
  await expect(page.getByRole('alert')).toBeVisible()
  await expect(page.getByRole('dialog').getByText(/Discord/)).toHaveCount(0)
  expect(await sentOf(page, 'slack_token_status')).toHaveLength(0)
  await page.keyboard.press('Escape')
  await row(page, /Login broken after update/).click()
  await expect(page.getByText('Replying to Discord threads is not supported yet.')).toBeVisible()
  await expect(page.locator('textarea')).toHaveCount(0)
})
