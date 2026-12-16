// The desktop app's own screens (`index.html`), run in Chromium over a mocked
// Tauri IPC: the Settings menu, Settings → Slack and Discord, the links into
// Settings, and the thread banner's Retry. Nothing here reaches a backend, Slack or the Keychain.
import { expect, test, type Page } from '@playwright/test'

type Call = { cmd: string; args: Record<string, unknown> }
interface Mock {
  calls: Call[]
  /** Answers of a command, used up in order; `hold` waits for `release()`. */
  next: Record<string, { error?: string; hold?: boolean }[]>
  release: () => void
  settings: Record<string, string>
  /** What the Discord commands answer; `hasToken` follows a save and a removal. */
  discord: { hasToken: boolean; contentIntent: boolean }
  dispatch: (event: string, payload: unknown) => void
}
type W = { __mock: Mock }

async function boot(page: Page, path: string, discord: Partial<Mock['discord']> = {}): Promise<void> {
  await page.addInitScript((discord) => {
    localStorage.setItem('devdy.locale', 'en')
    const handlers: Record<string, number[]> = {}
    const callbacks: Record<number, (e: unknown) => void> = {}
    let seq = 0
    let waiting: (() => void)[] = []
    const mock: Mock = {
      calls: [],
      next: {},
      release: () => {
        waiting.forEach((f) => f())
        waiting = []
      },
      settings: { language: 'en', slackAutoTranslate: 'false', discordAutoTranslate: 'false' },
      discord: { hasToken: false, contentIntent: true, ...discord },
      dispatch: (event, payload) => (handlers[event] ?? []).forEach((id) => callbacks[id]({ event, id, payload })),
    }
    const account = { id: 'a1', teamName: 'Acme', host: 'acme.slack.com', userName: 'alice', isBot: false, verified: true, missingScopes: [] }
    const thread = {
      id: 't1', title: 'Prod issue', titleCustom: false, projectId: null, workspace: 'Acme', workspaceDomain: 'acme.slack.com',
      channel: 'ops', fetchStatus: 'error', fetchErrorCode: 'translate_failed', fetchError: null, newCount: 0, replyCount: 0,
      createdAt: '2026-05-31T08:00:00Z', updatedAt: '2026-05-31T08:00:00Z', fetchedAt: '2026-05-31T08:00:00Z',
      threadUrl: 'https://acme.slack.com/archives/C1/p1', lastReplyAt: null, warnings: [], legacy: false, fileCount: 0,
      untranslatedCount: 1, preview: 'Hello', linkedRunCount: 0, provider: 'slack',
    }
    const message = {
      ts: '1', seq: 1, userId: 'U1', botId: null, authorName: 'alice', avatarPath: null, subtype: null, textRaw: 'Hello',
      textVi: null, translateStatus: 'error', translateError: null, editedTs: null, postedAt: '2026-05-31T08:00:00Z',
      reactions: [], fileIds: [],
    }
    const bot = () => ({
      appId: '1', botName: 'devdy-reader', ownerName: 'anna', contentIntent: mock.discord.contentIntent,
      inviteUrl: 'https://discord.com/oauth2/authorize?client_id=1',
    })
    const answers: Record<string, (a: Record<string, unknown>) => unknown> = {
      get_settings: () => ({ ...mock.settings }),
      update_setting: (a) => void (mock.settings[a.key as string] = a.value as string),
      list_slack_accounts: () => [account],
      add_slack_account: () => account,
      test_slack_account: () => account,
      get_discord_bot_status: () => ({ hasToken: mock.discord.hasToken }),
      set_discord_bot_token: () => ((mock.discord.hasToken = true), bot()),
      test_discord_bot: bot,
      delete_discord_bot_token: () => void (mock.discord.hasToken = false),
      get_slack_token_status: () => ({ state: 'ok', sources: [] }),
      list_slack_threads: () => [thread],
      get_slack_thread: () => ({ ...thread, messages: [message], users: {}, channels: {}, files: [], legacyContent: null }),
      refresh_slack_thread: () => thread,
      'plugin:event|listen': (a) => ((handlers[a.event as string] ??= []).push(a.handler as number), a.handler),
      'plugin:event|emit': (a) => mock.dispatch(a.event as string, a.payload),
    }
    Object.assign(window, {
      __mock: mock,
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
        transformCallback: (f: (e: unknown) => void) => ((callbacks[++seq] = f), seq),
        unregisterCallback() {},
        convertFileSrc: (p: string) => p,
        invoke: async (cmd: string, args: Record<string, unknown> = {}) => {
          mock.calls.push({ cmd, args })
          const step = mock.next[cmd]?.shift()
          if (step?.hold) await new Promise<void>((r) => waiting.push(r))
          if (step?.error) throw step.error
          if (answers[cmd]) return answers[cmd](args)
          return /^(list_|get_.*s$)/.test(cmd) ? [] : null
        },
      },
    })
  }, discord)
  await page.setViewportSize({ width: 1200, height: 900 })
  await page.goto(path)
}

const calls = (page: Page, cmd: string) =>
  page.evaluate((c) => (window as unknown as W).__mock.calls.filter((x) => x.cmd === c).map((x) => x.args), cmd)
const queue = (page: Page, cmd: string, ...steps: { error?: string; hold?: boolean }[]) =>
  page.evaluate(([c, s]) => void ((window as unknown as W).__mock.next[c] = s), [cmd, steps] as const)
const release = (page: Page) => page.evaluate(() => (window as unknown as W).__mock.release())

const token = (page: Page) => page.getByPlaceholder(/xoxp-/)
const add = (page: Page) => page.getByRole('button', { name: 'Add', exact: true })
const nav = (page: Page, name: string) => page.locator('nav').getByRole('button', { name, exact: true })

// ── Settings → Slack ─────────────────────────────────────────────────────────

test('Reload is locked while an action runs, and the action still ends', async ({ page }) => {
  await boot(page, '/settings?section=slack')
  await expect(page.getByText('acme.slack.com')).toBeVisible()
  // A failed test reloads the list, and that fails too: Reload shows.
  await queue(page, 'test_slack_account', { error: 'network: x' })
  await queue(page, 'list_slack_accounts', { error: 'network: x' })
  await page.getByRole('button', { name: 'Test', exact: true }).click()
  const reload = page.locator('button:not([title])', { hasText: 'Reload' })
  await expect(reload).toBeEnabled()

  await queue(page, 'add_slack_account', { hold: true })
  await token(page).fill('xoxp-fake')
  await add(page).click()
  await expect(reload).toBeDisabled()
  await release(page)
  await expect(page.getByText('Acme connected')).toBeVisible()
  await expect(page.getByRole('button', { name: 'Test', exact: true })).toBeEnabled()
  await expect(token(page)).toHaveValue('')
})

test('a list still loading when an action starts does not swallow its answer', async ({ page }) => {
  await boot(page, '/settings?section=slack')
  await expect(page.getByText('acme.slack.com')).toBeVisible()
  await queue(page, 'list_slack_accounts', { hold: true })
  await page.getByRole('button', { name: 'Test', exact: true }).click() // its reload hangs
  await token(page).fill('xoxp-fake')
  await add(page).click()
  await expect(page.getByText('Acme connected')).toBeVisible()
  await release(page)
  await token(page).fill('xoxp-other')
  await expect(add(page)).toBeEnabled()
})

test('a token Slack never judged stays in the field; a rejected one does not', async ({ page }) => {
  await boot(page, '/settings?section=slack')
  for (const [error, kept] of [['network: x', true], ['rate_limited: x', true], ['invalid_auth: x', false]] as const) {
    await token(page).fill('xoxp-fake')
    await queue(page, 'add_slack_account', { error })
    await add(page).click()
    await expect(token(page)).toBeEnabled()
    await expect(token(page)).toHaveAttribute('aria-invalid', 'true')
    await expect(token(page)).toHaveValue(kept ? 'xoxp-fake' : '')
  }
})

test('the auto-translate switch is read again on every visit', async ({ page }) => {
  await boot(page, '/settings?section=slack')
  const toggle = page.getByRole('switch', { name: 'Auto-translate Slack threads' })
  await expect(toggle).toHaveAttribute('aria-checked', 'false')
  await nav(page, 'Discord').click()
  await page.evaluate(() => void ((window as unknown as W).__mock.settings.slackAutoTranslate = 'true')) // flipped on the web
  await nav(page, 'Slack').click()
  await expect(toggle).toHaveAttribute('aria-checked', 'true')
})

test('a token that works says so on its row, until the next test or a failure', async ({ page }) => {
  await boot(page, '/settings?section=slack')
  const row = page.getByRole('listitem').filter({ hasText: 'acme.slack.com' })
  await expect(row).not.toContainText('Working normally')
  const test = row.getByRole('button', { name: 'Test', exact: true })
  await test.click()
  await expect(row.getByRole('status')).toHaveText(/Working normally\s*Can read and send messages/)
  await queue(page, 'test_slack_account', { hold: true, error: 'invalid_auth: x' })
  await test.click()
  await expect(row.getByRole('status')).toHaveCount(0)
  await release(page)
  await expect(row.getByRole('alert')).toContainText('Slack rejected this token')
  await expect(row.getByRole('button', { name: 'Remove Acme' })).toBeEnabled()
})

// ── Settings → Discord ───────────────────────────────────────────────────────

const discordToken = (page: Page) => page.getByPlaceholder('Bot token from the Developer Portal')
const discordCard = (page: Page) => page.locator('.ui-card').filter({ has: discordToken(page) })

test('Discord: no bot → a rejected token → a saved one shows the bot', async ({ page }) => {
  await boot(page, '/settings?section=discord')
  const card = discordCard(page)
  await expect(card).toContainText('No bot yet')
  await expect(card.getByText('Add a bot')).toBeVisible()
  await expect(card.getByRole('button', { name: 'Test' })).toHaveCount(0)

  await queue(page, 'set_discord_bot_token', { error: 'invalid_auth: x' })
  await discordToken(page).fill('fake')
  await card.getByRole('button', { name: 'Save' }).click()
  await expect(card.getByRole('alert')).toBeVisible()
  await expect(discordToken(page)).toHaveValue('')
  await expect(card).toContainText('No bot yet')

  await discordToken(page).fill('fake')
  await discordToken(page).press('Enter')
  await expect(card).toContainText('devdy-reader')
  await expect(card).toContainText('owner: anna')
  await expect(card.getByRole('status')).toContainText('Message Content Intent is on')
  await expect(card.getByText('Replace the token')).toBeVisible()
  await expect(card.getByRole('button', { name: 'Add to a server' })).toBeVisible()
})

test('Discord: a saved bot is untested; testing shows the result in its row', async ({ page }) => {
  await boot(page, '/settings?section=discord', { hasToken: true, contentIntent: false })
  const card = discordCard(page)
  const test = card.getByRole('button', { name: 'Test', exact: true })
  await expect(card).toContainText('Not tested yet')
  await expect(card.getByRole('button', { name: 'Add to a server' })).toHaveCount(0)

  await queue(page, 'test_discord_bot', { hold: true })
  await test.click()
  await expect(test).toBeDisabled()
  await expect(card.getByRole('button', { name: 'Remove token' })).toBeDisabled()
  await release(page)
  await expect(card.getByRole('status')).toContainText('Message Content Intent is off')

  await queue(page, 'test_discord_bot', { error: 'invalid_auth: x' })
  await test.click()
  await expect(card.getByRole('alert')).toBeVisible()
  await expect(card.getByRole('status')).toHaveCount(0)
  await expect(card).toContainText('Not tested yet')

  await card.getByRole('button', { name: 'Remove token' }).click()
  await page.getByRole('button', { name: 'Remove', exact: true }).click()
  await expect(card).toContainText('No bot yet')
})

// ── The menu ─────────────────────────────────────────────────────────────────

test('the menu is grouped; a narrow pane keeps icons with their names as tooltips', async ({ page }) => {
  await boot(page, '/settings')
  const menu = page.getByRole('navigation', { name: 'Settings' })
  await expect(menu.getByRole('group')).toHaveCount(4)
  await expect(menu.getByText('Code & cloud')).toBeVisible()
  await expect(menu.getByRole('group', { name: 'Communication' }).getByRole('button')).toHaveText(['Slack', 'Discord', 'Google', 'Inbox API'])
  await expect(nav(page, 'General')).toHaveAttribute('aria-current', 'page')

  await page.setViewportSize({ width: 800, height: 900 })
  await expect(menu.getByText('Code & cloud')).toBeHidden()
  await expect(nav(page, 'Codex')).toHaveAttribute('title', 'Codex')
  await nav(page, 'Codex').click()
  await expect(page.locator('.ui-card:visible', { hasText: 'Codex Accounts' }).first()).toBeVisible()
})

// ── Links into Settings ──────────────────────────────────────────────────────

test('"Open Slack / Discord settings" works again after another section was picked', async ({ page }) => {
  await boot(page, '/settings')
  const open = (section: string) =>
    page.evaluate((s) => (window as unknown as W).__mock.dispatch('slack-window:open-route', { path: `/settings?section=${s}` }), section)
  const slack = token(page)
  const discord = page.getByRole('switch', { name: 'Auto-translate Discord threads' })
  await expect(nav(page, 'General')).toBeVisible()
  for (const [section, shown] of [['slack', slack], ['discord', discord]] as const) {
    for (let i = 0; i < 2; i++) {
      await open(section)
      await expect(shown).toBeVisible()
      await nav(page, 'General').click()
      await expect(shown).toHaveCount(0)
      await expect(page).toHaveURL(/section=general$/)
    }
  }
})

test('other section links still work, old names included', async ({ page }) => {
  await boot(page, '/settings?section=slackCustomers')
  await expect(token(page)).toBeVisible()
  await expect(page).toHaveURL(/section=slackCustomers$/)
  await page.goto('/settings?section=sync')
  await expect(nav(page, 'Backup')).toHaveClass(/font-medium/)
  await page.goto('/settings?section=nope')
  await expect(nav(page, 'General')).toHaveClass(/font-medium/)
  await nav(page, 'Slack').click()
  await expect(token(page)).toBeVisible()
})

// ── Thread banner ────────────────────────────────────────────────────────────

test('Retry after a failed translation translates again instead of refreshing', async ({ page }) => {
  await boot(page, '/slack')
  await page.getByText('Prod issue').first().click()
  await page.getByRole('button', { name: 'Retry', exact: true }).click()
  await expect.poll(() => calls(page, 'translate_slack_thread')).toEqual([{ id: 't1' }])
  expect(await calls(page, 'refresh_slack_thread')).toHaveLength(0)
})
