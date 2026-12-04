// The web PR Inbox / GitHub Mentions panes against a Host with
// `inbox_settings`: fetch errors in words, the desktop's empty state /
// skeleton / partial-failure refresh, the account chip from the configured
// accounts, a live clock, the sidebar badge rule, the mention cards' times and
// the settings Filter & display holds (background check, review prompts,
// lookback, AI sorting, check prompt). Uses its own "inbox-settings" fixture.
import { expect, test, type Page } from '@playwright/test'
import { LINK, NOW, prepare } from './helpers'

type Sent = {
  action: string
  minutes?: number
  days?: number
  enabled?: boolean
  prompt_kind?: string
  saved_prompt_id?: string
  text?: string
}

async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}

async function waitSent(page: Page, match: (c: Sent) => boolean): Promise<Sent> {
  await expect.poll(async () => (await sent(page)).some(match)).toBe(true)
  return (await sent(page)).find(match)!
}

async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (x: unknown) => void } }).__controllerFake.emit(f), frame)
}

async function openPane(page: Page, hash: string, key: string, query = '', opts: { prepared?: boolean } = {}) {
  if (!opts.prepared) await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=inbox-settings&layout=desktop${query}#/${hash}`)
  const pane = page.locator(`[data-pane="left"] [data-pane-key="${key}"]`)
  await expect(pane).toBeVisible()
  return pane
}

const prPane = (page: Page, query = '') => openPane(page, 'pr-inbox', 'prInbox', query)
const mentionsPane = (page: Page, query = '') => openPane(page, 'github-mentions', 'mentions', query)

async function openOptions(page: Page, pane: ReturnType<Page['locator']>) {
  await pane.getByRole('button', { name: 'Filter & display' }).click()
  const dlg = page.getByRole('dialog', { name: 'Filter & display' })
  await expect(dlg).toBeVisible()
  return dlg
}

// ── PR Inbox ─────────────────────────────────────────────────────────────────

test.describe('PR inbox pane · inbox settings', () => {
  test('a failed fetch reads in words; the partial-failure banner refreshes', async ({ page }) => {
    const pane = await prPane(page)
    await expect(pane.getByText('Could not fetch from GitHub — showing the last list.')).toBeVisible()
    await expect(pane.getByText('refresh_failed')).toHaveCount(0)
    const banner = pane.getByText('personal — ', { exact: false })
    await expect(banner).toBeVisible()
    const before = (await sent(page)).filter(c => c.action === 'pr_inbox_refresh').length
    // The banner's own Refresh (the header has the other one).
    await pane.getByRole('button', { name: 'Refresh' }).nth(1).click()
    await expect.poll(async () => (await sent(page)).filter(c => c.action === 'pr_inbox_refresh').length).toBe(before + 1)
  })

  test('the "review as" chip follows the configured accounts', async ({ page }) => {
    const pane = await prPane(page)
    // Two accounts can fetch (the third has no token): the chip shows on
    // every card, though the inbox itself names one account.
    await expect(pane.getByRole('img', { name: 'Review as work' }).first()).toBeVisible()
  })

  test('older Host: no account list → no chip with a single account', async ({ page }) => {
    const pane = await prPane(page, '&dropFeatures=inbox_settings')
    await emit(page, { kind: 'pr_inbox', items: [], refreshing: false })
    await expect(pane.getByRole('img', { name: 'Review as work' })).toHaveCount(0)
  })

  test('empty inbox: the desktop body and a Refresh button; card-shaped skeleton while loading', async ({ page }) => {
    const pane = await prPane(page)
    await emit(page, { kind: 'pr_inbox', items: [], refreshing: false })
    await expect(pane.getByText('No PRs waiting for review')).toBeVisible()
    await expect(pane.getByText(/Collect every PR you've been requested to review/)).toBeVisible()
    await pane.getByRole('button', { name: 'Refresh', exact: true }).last().click()
    await waitSent(page, c => c.action === 'pr_inbox_refresh')
    await emit(page, { kind: 'pr_inbox', items: [], refreshing: true })
    await expect(pane.locator('.animate-fade-rise.rounded-lg.border')).toHaveCount(5)
  })

  test('Filter & display: background check interval and the review prompt editor', async ({ page }) => {
    const pane = await prPane(page)
    const dlg = await openOptions(page, pane)
    await expect(dlg.getByText('Check for new PRs')).toBeVisible()
    await dlg.getByRole('button', { name: '15m' }).click()
    expect((await waitSent(page, c => c.action === 'pr_inbox_set_poll')).minutes).toBe(15)

    await dlg.getByRole('button', { name: 'First review prompt' }).click()
    const editor = page.getByRole('dialog', { name: 'First review prompt' })
    await expect(editor).toBeVisible()
    expect((await waitSent(page, c => c.action === 'pr_prompt_get')).prompt_kind).toBe('review')
    const text = editor.getByRole('textbox')
    await expect(text).toHaveValue('Review this PR carefully.')
    await text.fill('Review security first.')
    await editor.getByRole('button', { name: 'Save' }).click()
    const set = await waitSent(page, c => c.action === 'pr_prompt_set')
    expect(set).toMatchObject({ prompt_kind: 'review', text: 'Review security first.' })
    await expect(editor).toBeHidden()
  })

  test('an older Host: the interval and prompts stay out of the modal', async ({ page }) => {
    const pane = await prPane(page, '&dropFeatures=inbox_settings')
    const dlg = await openOptions(page, pane)
    await expect(dlg.getByText('Check for new PRs')).toHaveCount(0)
    await expect(dlg.getByRole('button', { name: 'First review prompt' })).toHaveCount(0)
  })

  test('relative times keep up with the clock', async ({ page }) => {
    await page.clock.install({ time: NOW })
    await page.addInitScript((t) => {
      localStorage.setItem('devdy.controller.session.v1', JSON.stringify(t))
    }, { ...LINK, token: 'fake-session-token', last_used_at: NOW.getTime() })
    const pane = await openPane(page, 'pr-inbox', 'prInbox', '', { prepared: true })
    const card = pane.locator('[data-inbox-key]', { hasText: 'Add dark mode toggle to settings' })
    await expect(card).toContainText('2 hr ago')
    await page.clock.runFor(61 * 60_000)
    await expect(card).toContainText('3 hr ago')
  })

  test('sidebar badge: the PRs the inbox shows (bots hidden), as on the desktop', async ({ page }) => {
    const pane = await prPane(page)
    const badge = page.getByTitle('Waiting for your review')
    // 6 PRs: the bot PR and the one reviewed with another account are hidden.
    await expect(badge).toHaveText('4')
    const dlg = await openOptions(page, pane)
    await dlg.getByRole('switch', { name: 'Hide bots' }).click()
    await expect(badge).toHaveText('5')
  })
})

// ── GitHub Mentions ──────────────────────────────────────────────────────────

test.describe('mentions pane · inbox settings', () => {
  test('a failed fetch reads in words; each failed account says why', async ({ page }) => {
    const pane = await mentionsPane(page)
    await expect(pane.getByText('refresh_failed')).toHaveCount(0)
    await expect(pane.getByText('personal: the token was refused — check it in Settings')).toBeVisible()
  })

  test('cards: time and stale flag from when the tag was written', async ({ page }) => {
    // A 1×1 PNG for the tagger's avatar (the fixture's host is not real).
    const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==', 'base64')
    await page.route('https://avatars.example.test/**', (route) => route.fulfill({ contentType: 'image/png', body: png }))
    const pane = await mentionsPane(page)
    const card = pane.locator('[data-inbox-key="acct-1:thread-99"]')
    // The thread moved an hour ago; the tag is four days old.
    await expect(card).toContainText('4d')
    await expect(card.getByText('(Waiting for more than 3 days)')).toBeAttached()
    await expect(card.locator('img[src="https://avatars.example.test/u/1"]')).toBeAttached()
  })

  test('the Done tab and the empty hint use the Host\'s lookback', async ({ page }) => {
    const pane = await mentionsPane(page)
    await emit(page, { kind: 'mentions', items: [], refreshing: false, lookback_days: 14 })
    await expect(pane.getByText(/Mentions from the last 14 days/)).toBeVisible()
  })

  test('Filter & display: lookback, AI sorting and the check prompt', async ({ page }) => {
    const pane = await mentionsPane(page)
    const dlg = await openOptions(page, pane)
    await dlg.getByRole('button', { name: '14 days' }).click()
    expect((await waitSent(page, c => c.action === 'mentions_set_lookback')).days).toBe(14)
    await dlg.getByRole('switch', { name: 'Sort with AI' }).click()
    expect((await waitSent(page, c => c.action === 'mentions_set_ai_triage')).enabled).toBe(false)

    await dlg.getByRole('button', { name: /Check with AI prompt/ }).click()
    const editor = page.getByRole('dialog', { name: 'Check with AI prompt' })
    await expect(editor.getByRole('textbox')).toHaveValue('Explain what is asked.')
    // Pick the saved prompt from the Host's library.
    await editor.getByRole('button', { name: 'Custom (default when blank)' }).click()
    await page.getByRole('option', { name: 'Strict check' }).click()
    await editor.getByRole('button', { name: 'Save' }).click()
    expect((await waitSent(page, c => c.action === 'mention_prompt_set')).saved_prompt_id).toBe('sp-strict')
  })

  test('an older Host: lookback, AI sorting and the prompt stay out', async ({ page }) => {
    const pane = await mentionsPane(page, '&dropFeatures=inbox_settings')
    const dlg = await openOptions(page, pane)
    await expect(dlg.getByText('Look back')).toHaveCount(0)
    await expect(dlg.getByRole('switch', { name: 'Sort with AI' })).toHaveCount(0)
    await expect(dlg.getByRole('button', { name: /Check with AI prompt/ })).toHaveCount(0)
  })
})
