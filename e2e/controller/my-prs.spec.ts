// "My PRs" tabs (to fix / waiting / ready to merge) — phone + desktop layout
// tests (feature flag on and off). Uses the dedicated "my-prs" fixture which
// carries a `my_prs` host feature and four PRs spread across all four groups
// (action / ready / waiting / draft). Grouping inside the tabs: pr-inbox-tabs.spec.ts.
// Does not touch the shared "default" fixture used by the phone baseline guard.
import { readFileSync } from 'node:fs'
import { expect, test, type Page } from '@playwright/test'
import type { FakeControl } from '../../src/controller/testing/fakeConnection'
import { LINK, prepare, sentActions } from './helpers'

const fixture = JSON.parse(readFileSync(new URL('./fixtures/my-prs.json', import.meta.url), 'utf8')) as {
  replies: { my_prs_list: [{ items: Record<string, unknown>[] }] }
}

const PHONE = { width: 390, height: 844 }
const DESKTOP = { width: 1440, height: 900 }

/** A seen record that started long before the fixture's responses. */
async function seedSeen(page: Page, host: string, keys: Record<string, string> = {}) {
  await page.addInitScript(([key, value]) => {
    if (localStorage.getItem(key) === null) localStorage.setItem(key, value)
  }, [`devdy.controller.myPrs.seen.${host}`, JSON.stringify({ since: '2026-01-01T00:00:00Z', keys })])
}

/** Open the "Fix" tab on the phone; returns the action PR's card. */
async function openMine(page: Page, name = 'my-prs') {
  await prepare(page, { token: true })
  await page.goto(`/controller.html?fixture=${name}`)
  await page.getByRole('tab', { name: 'PRs' }).click()
  await page.getByRole('button', { name: /^Fix/ }).click()
  // Let the replies to the gate's and the tab's requests land first.
  await expect.poll(async () => (await sentActions(page)).filter((a) => a === 'my_prs_list').length).toBeGreaterThan(1)
  await page.evaluate(() => new Promise((resolve) => setTimeout(resolve, 50)))
  return page.getByRole('button', { name: /Fix authentication token refresh/ })
}

/** A `my_prs` frame from the Host: the fixture's, with `over`. */
async function emitMyPrs(page: Page, over: object) {
  await page.evaluate((f) => (window as unknown as { __controllerFake: FakeControl }).__controllerFake.emit(f), { ...fixture.replies.my_prs_list[0], ...over })
}

/** Let the test hide and show the browser tab. */
async function controlVisibility(page: Page): Promise<(visible: boolean) => Promise<void>> {
  await page.addInitScript(() => {
    let visible = true
    Object.defineProperty(document, 'hidden', { configurable: true, get: () => !visible })
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => (visible ? 'visible' : 'hidden') })
    ;(window as unknown as { __setVisible: (v: boolean) => void }).__setVisible = (v) => {
      visible = v
      document.dispatchEvent(new Event('visibilitychange'))
    }
  })
  return (visible) => page.evaluate((v) => (window as unknown as { __setVisible: (v: boolean) => void }).__setVisible(v), visible)
}

/** The fixture's PRs, with a response to the first that nobody has seen yet. */
function withNewResponse() {
  const activity = { author: 'dave', kind: 'commented', body: 'One more thing', at: '2026-06-01T09:58:00Z' }
  return fixture.replies.my_prs_list[0].items.map((i, n) => (n ? i : { ...i, last_activity: activity }))
}

async function openDesktopPrPane(page: Parameters<typeof prepare>[0]) {
  await prepare(page, { token: true })
  await page.setViewportSize(DESKTOP)
  await page.goto('/controller.html?fixture=my-prs&layout=desktop#/pr-inbox')
  const pane = page.locator('[data-pane="left"] [data-pane-key="prInbox"]')
  await expect(pane).toBeVisible()
  return pane
}

test.describe('My PRs (host feature present)', () => {
  test.use({ viewport: PHONE })

  test('sub-tabs appear on PR tab when host has my_prs', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=my-prs')
    // Wait for the session to be ready
    await expect(page.getByRole('tab', { name: 'PRs' })).toBeVisible()
    await page.getByRole('tab', { name: 'PRs' }).click()
    // Wait for the sub-tab switcher to appear: short labels on the phone.
    for (const name of [/^Review( \d+)?$/, /^Fix/, /^Waiting/, /^Merge/]) {
      await expect(page.getByRole('button', { name })).toBeVisible()
    }
  })

  test('each sub-tab lists its PRs, grouped by project', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=my-prs')
    await expect(page.getByRole('tab', { name: 'PRs' })).toBeVisible()
    await page.getByRole('tab', { name: 'PRs' }).click()
    await expect(page.getByRole('button', { name: /^Review( \d+)?$/ })).toHaveAttribute('aria-pressed', 'true')

    await page.getByRole('button', { name: /^Fix/ }).click()
    const main = page.getByRole('main').last()
    await expect(main.getByRole('button', { name: /^API Backend\s*1/ })).toBeVisible()
    await expect(main.getByText('Fix authentication token refresh')).toBeVisible()
    // Drafts are fixes too, with their chip.
    await expect(main.getByRole('button', { name: /^Mobile App\s*1/ })).toBeVisible()
    await expect(main.getByRole('button', { name: /Draft\s*\[WIP\] Push notification redesign/ })).toBeVisible()
    await expect(main.getByText('Add dark mode support to landing page')).toHaveCount(0)

    await page.getByRole('button', { name: /^Waiting/ }).click()
    await expect(main.getByRole('button', { name: /^Not in devdy\s*1/ })).toBeVisible()
    await expect(main.getByText('Improve error messages for missing config')).toBeVisible()

    await page.getByRole('button', { name: /^Merge/ }).click()
    await expect(main.getByRole('button', { name: /^Website\s*1/ })).toBeVisible()
    await expect(main.getByText('Add dark mode support to landing page')).toBeVisible()
  })

  test('a row shows why it needs the user and who reviewed it', async ({ page }) => {
    const card = await openMine(page)
    await expect(card.getByText('2 unresolved threads')).toBeVisible()
    await expect(card.getByText('CI failed')).toBeVisible()
    await expect(card.getByRole('img', { name: 'Reviewers: alice: Changes requested' })).toBeVisible()
    // Nothing but the review: said in words.
    const items = fixture.replies.my_prs_list[0].items
    await emitMyPrs(page, { items: [{ ...items[0], ci_state: 'SUCCESS', unresolved_count: 0, threads: [] }] })
    await expect(card.getByText('Changes requested', { exact: true })).toBeVisible()
  })

  test('the sub-tabs carry counts and the new-response dot of their own PRs', async ({ page }) => {
    await seedSeen(page, LINK.host_fingerprint)
    const card = await openMine(page)
    const fix = page.getByRole('button', { name: /^Fix/ })
    const merge = page.getByRole('button', { name: /^Merge/ })
    await expect(fix).toContainText('2')
    await expect(page.getByRole('button', { name: /^Waiting/ })).toContainText('1')
    await expect(merge).toContainText('1')
    await expect(page.getByRole('button', { name: /^Review( \d+)?$/ })).toContainText('0')
    const fixDot = fix.getByRole('img', { name: 'New response' })
    const mergeDot = merge.getByRole('img', { name: 'New response' })
    await expect(fixDot).toBeVisible()
    await expect(mergeDot).toBeVisible()
    await expect(page.getByRole('button', { name: /^Waiting/ }).getByRole('img', { name: 'New response' })).toHaveCount(0)

    await card.click()
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(fixDot).toHaveCount(0)
    await expect(mergeDot).toBeVisible()

    await merge.click()
    await page.getByRole('button', { name: /Add dark mode support/ }).click()
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(mergeDot).toHaveCount(0)
  })

  test('the Fix groups sum up new responses and failed CI', async ({ page }) => {
    await seedSeen(page, LINK.host_fingerprint)
    await openMine(page)
    await expect(page.locator('[data-my-pr-group]').first()).toContainText('1 new response · 1 CI failed')
  })

  test('search matches a reviewer, and says when nothing does', async ({ page }) => {
    const card = await openMine(page)
    await page.getByRole('button', { name: /^Waiting/ }).click()
    const search = page.getByPlaceholder('Search title, #number, repo, reviewer…')
    await search.fill('carol')
    await expect(page.getByText('Improve error messages for missing config')).toBeVisible()
    await expect(card).toHaveCount(0)
    await search.fill('zzz')
    await expect(page.getByText('No PRs match the search.')).toBeVisible()
  })

  test('tapping a My PR card opens the detail sheet', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=my-prs')
    await expect(page.getByRole('tab', { name: 'PRs' })).toBeVisible()
    await page.getByRole('tab', { name: 'PRs' }).click()
    await page.getByRole('button', { name: /^Fix/ }).click()

    // Tap the action-group PR
    await page.getByText('Fix authentication token refresh').click()

    // Sheet should appear with MyPrDetails: an Open on GitHub button
    await expect(page.getByRole('dialog')).toBeVisible()
    await expect(page.getByRole('button', { name: /Open on GitHub/i })).toBeVisible()
  })

  test('Escape closes the detail sheet', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=my-prs')
    await expect(page.getByRole('tab', { name: 'PRs' })).toBeVisible()
    await page.getByRole('tab', { name: 'PRs' }).click()
    await page.getByRole('button', { name: /^Fix/ }).click()

    await page.getByText('Fix authentication token refresh').click()
    await expect(page.getByRole('dialog')).toBeVisible()

    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog')).not.toBeVisible()
  })

  test('the new-response dot shows, then goes once the PR is opened', async ({ page }) => {
    await seedSeen(page, LINK.host_fingerprint)
    const card = await openMine(page)
    const dot = card.getByRole('img', { name: 'New response' })
    await expect(dot).toBeVisible()
    await card.click()
    await page.getByRole('dialog').getByRole('button', { name: 'Open on GitHub' }).waitFor()
    await page.keyboard.press('Escape')
    await expect(page.getByRole('dialog')).toHaveCount(0)
    await expect(dot).toHaveCount(0)
    // Kept across a reload.
    await page.reload()
    await page.getByRole('tab', { name: 'PRs' }).click()
    await page.getByRole('button', { name: /^Fix/ }).click()
    await expect(card).toBeVisible()
    await expect(dot).toHaveCount(0)
  })

  test('what was seen on another Host does not count here', async ({ page }) => {
    await seedSeen(page, 'ef'.repeat(32), { 'acme/api#101': '2026-06-01T07:00:00Z' })
    await seedSeen(page, LINK.host_fingerprint)
    const card = await openMine(page)
    await expect(card.getByRole('img', { name: 'New response' })).toBeVisible()
  })

  test('refresh and a second tap on the tab act on the list shown', async ({ page }) => {
    await openMine(page)
    let from = (await sentActions(page)).length
    await page.getByRole('button', { name: 'Fetch from GitHub' }).click()
    await expect.poll(async () => (await sentActions(page)).slice(from)).toContain('my_prs_refresh')
    expect((await sentActions(page)).slice(from)).not.toContain('pr_inbox_refresh')

    from = (await sentActions(page)).length
    await page.getByRole('tab', { name: 'PRs', exact: true }).click()
    await expect.poll(async () => (await sentActions(page)).slice(from)).toContain('my_prs_list')
    expect((await sentActions(page)).slice(from)).not.toContain('pr_inbox_list')

    await page.getByRole('button', { name: /^Review( \d+)?$/ }).click()
    from = (await sentActions(page)).length
    await page.getByRole('button', { name: 'Fetch from GitHub' }).click()
    await expect.poll(async () => (await sentActions(page)).slice(from)).toContain('pr_inbox_refresh')
    expect((await sentActions(page)).slice(from)).not.toContain('my_prs_refresh')
  })

  test('a refused refresh says why, stops the spinner and keeps the list', async ({ page }) => {
    const card = await openMine(page)
    await page.evaluate(() => {
      const fake = (window as unknown as { __controllerFake: FakeControl }).__controllerFake
      fake.refuse.my_prs_refresh = 'rate_limited'
    })
    // The fixture has no frame for this action, so only the refusal answers.
    await page.getByRole('button', { name: 'Fetch from GitHub' }).click()
    await expect(page.getByRole('button', { name: 'Dismiss' })).toBeVisible()
    await expect(page.getByRole('button', { name: 'Fetch from GitHub' })).toBeEnabled()
    await expect(card).toBeVisible()
  })

  test('a Host that has not fetched yet is loading; a failed first fetch can be retried', async ({ page }) => {
    await openMine(page, 'my-prs-first-fetch')
    const main = page.getByRole('main').last()
    await expect(main.getByText('Loading…')).toBeVisible()
    await expect(page.getByText('No open PRs')).toHaveCount(0)

    await emitMyPrs(page, { items: [], fetched_at: null, error: 'refresh_failed' })
    const from = (await sentActions(page)).length
    await page.getByRole('button', { name: 'Try again' }).click()
    await expect.poll(async () => (await sentActions(page)).slice(from)).toContain('my_prs_refresh')
    await expect(main.getByText('Loading…')).toBeVisible()
  })

  test('an account that failed is named above the list', async ({ page }) => {
    const card = await openMine(page)
    await emitMyPrs(page, { failed_accounts: ['Work'] })
    await expect(page.getByText('Could not fetch for: Work. Some PRs may be missing.')).toBeVisible()
    await expect(card).toBeVisible()
  })

  test('the open sheet follows the list, counts new responses as seen and closes when the PR goes', async ({ page }) => {
    await seedSeen(page, LINK.host_fingerprint)
    const card = await openMine(page)
    await card.click()
    const dialog = page.getByRole('dialog')
    await expect(dialog).toBeVisible()
    const items = fixture.replies.my_prs_list[0].items
    const activity = { author: 'dave', kind: 'commented', body: 'One more thing', at: '2026-06-01T09:58:00Z' }
    await emitMyPrs(page, { items: items.map((i, n) => (n ? i : { ...i, title: 'Renamed PR', last_activity: activity })) })
    await expect(dialog.getByText('Renamed PR')).toBeVisible()
    await page.keyboard.press('Escape')
    const renamed = page.getByRole('button', { name: /Renamed PR/ })
    await expect(renamed).toBeVisible()
    await expect(renamed.getByRole('img', { name: 'New response' })).toHaveCount(0)

    await renamed.click()
    await expect(dialog).toBeVisible()
    await emitMyPrs(page, { items: items.slice(1) })
    await expect(dialog).toHaveCount(0)
    await expect(page.getByText('This PR is no longer in your open PRs.')).toBeVisible()
  })

  test('a response that arrives in a hidden tab stays new until the user is back', async ({ page }) => {
    await seedSeen(page, LINK.host_fingerprint)
    const setVisible = await controlVisibility(page)
    const card = await openMine(page)
    // Behind the sheet the list is inert: look it up by attribute, not by role.
    const dot = page.locator('button', { hasText: 'Fix authentication token refresh' }).locator('[aria-label="New response"]')
    await card.click()
    await expect(page.getByRole('dialog')).toBeVisible()
    await expect(dot).toHaveCount(0)
    await setVisible(false)
    await emitMyPrs(page, { items: withNewResponse() })
    await expect(dot).toHaveCount(1)
    await page.waitForTimeout(200)
    await expect(dot).toHaveCount(1)
    await setVisible(true)
    await expect(dot).toHaveCount(0)
  })

  test('my_prs_list command is sent on load', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=my-prs')
    // The store loads badges on auth — my_prs_list should be sent automatically
    await page.waitForFunction(
      () => ((window as unknown as { __controllerFake?: { sent: { action: string }[] } }).__controllerFake?.sent ?? [])
        .some(c => c.action === 'my_prs_list'),
    )
    const actions = await sentActions(page)
    expect(actions).toContain('my_prs_list')
  })

  test('phone sheet shows reviewers and threads from MyPrDetails', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=my-prs')
    await expect(page.getByRole('tab', { name: 'PRs' })).toBeVisible()
    await page.getByRole('tab', { name: 'PRs' }).click()
    await page.getByRole('button', { name: /^Fix/ }).click()

    // Tap the action-group PR which has a reviewer and a thread in the fixture
    await page.getByText('Fix authentication token refresh').click()
    const dialog = page.getByRole('dialog')
    await expect(dialog).toBeVisible()

    await expect(dialog.getByText('api #101')).toBeVisible()
    await expect(dialog.getByText('CI failed')).toBeVisible()
    // Reviewer (alice, changes_requested) — scoped to the dialog
    await expect(dialog.getByText('alice').first()).toBeVisible()
    // Thread body — scoped to the dialog
    await expect(dialog.getByText('Please fix the error handling in refresh flow.')).toBeVisible()
  })
})

// ── host feature absent ───────────────────────────────────────────────────────

test.describe('My PRs (host feature absent)', () => {
  test.use({ viewport: PHONE })

  test('sub-tabs are not shown when host lacks my_prs', async ({ page }) => {
    // Use the default fixture which does NOT include my_prs in hostFeatures
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=default')
    await expect(page.getByRole('tab', { name: 'PRs' })).toBeVisible()
    await page.getByRole('tab', { name: 'PRs' }).click()

    // The PR inbox content should be visible (unchanged)
    await expect(page.getByText('Add dark mode toggle to settings')).toBeVisible()

    // No sub-tab switcher
    await expect(page.getByRole('button', { name: /^Fix/ })).not.toBeVisible()
  })
})

test.describe('My PRs — desktop pane', () => {
  test('sub-tabs appear on desktop PR pane when host has my_prs', async ({ page }) => {
    const pane = await openDesktopPrPane(page)
    for (const name of [/^Needs my review/, /^Needs my fixes/, /^Waiting for review/, /^Ready to merge/]) {
      await expect(pane.getByRole('button', { name })).toBeVisible()
    }
    await expect(pane.getByRole('button', { name: /^Needs my review/ })).toHaveAttribute('aria-pressed', 'true')
  })

  test('a response that arrives in a hidden tab stays new until the user is back', async ({ page }) => {
    await seedSeen(page, LINK.host_fingerprint)
    const setVisible = await controlVisibility(page)
    const pane = await openDesktopPrPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    const row = pane.locator('[data-my-pr-key="acme/api#101"]')
    const dot = row.getByRole('img', { name: 'New response' })
    await row.getByRole('button', { name: /Details for #101/i }).click()
    await expect(dot).toHaveCount(0)
    await setVisible(false)
    await emitMyPrs(page, { items: withNewResponse() })
    await expect(dot).toBeVisible()
    await page.waitForTimeout(200)
    await expect(dot).toBeVisible()
    await setVisible(true)
    await expect(dot).toHaveCount(0)
  })

  test('each My PRs tab on desktop lists its PRs, grouped by project', async ({ page }) => {
    const pane = await openDesktopPrPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    await expect(pane.getByText('Fix authentication token refresh')).toBeVisible()
    await expect(pane.getByText('[WIP] Push notification redesign')).toBeVisible()
    await expect(pane.getByRole('button', { name: /^API Backend\s*1/ })).toBeVisible()
    await expect(pane.getByRole('button', { name: /^Mobile App\s*1/ })).toBeVisible()
    await expect(pane.getByText('Add dark mode support to landing page')).toHaveCount(0)

    await pane.getByRole('button', { name: /^Waiting for review/ }).click()
    await expect(pane.getByText('Improve error messages for missing config')).toBeVisible()
    await expect(pane.getByRole('button', { name: /^Not in devdy\s*1/ })).toBeVisible()

    await pane.getByRole('button', { name: /^Ready to merge/ }).click()
    await expect(pane.getByText('Add dark mode support to landing page')).toBeVisible()
    await expect(pane.getByRole('button', { name: /^Website\s*1/ })).toBeVisible()
  })

  test('drafts can be hidden in the options, and brought back from an empty search', async ({ page }) => {
    const pane = await openDesktopPrPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    const draft = pane.getByText('[WIP] Push notification redesign')
    await expect(draft).toBeVisible()

    await pane.getByRole('button', { name: 'Filter & display' }).click()
    const dialog = page.getByRole('dialog')
    await dialog.getByRole('switch', { name: 'Show draft PRs' }).click()
    await dialog.getByRole('button', { name: 'Close' }).last().click()
    await expect(draft).toHaveCount(0)

    await pane.getByPlaceholder(/reviewer…/).fill('push notification')
    await pane.getByRole('button', { name: 'Show drafts' }).click()
    await expect(draft).toBeVisible()
  })

  test('tabs sit under the title with counts and the dot, which goes once seen', async ({ page }) => {
    await seedSeen(page, LINK.host_fingerprint, { 'acme/website#55': '2026-06-01T05:30:00Z' })
    const pane = await openDesktopPrPane(page)
    const mine = pane.getByRole('button', { name: /^Needs my fixes/ })
    await expect(mine).toContainText('2')
    const title = await pane.getByRole('heading', { level: 1 }).boundingBox()
    expect((await mine.boundingBox())!.y).toBeGreaterThan(title!.y + title!.height)
    const dot = mine.getByRole('img', { name: 'New response' })
    await expect(dot).toBeVisible()
    await mine.click()
    await pane.getByRole('button', { name: 'Details for #101' }).click()
    await expect(dot).toHaveCount(0)
    await expect(pane.getByRole('img', { name: 'New response' })).toHaveCount(0)
  })

  test('the account shows on the rows only when there are several', async ({ page }) => {
    const pane = await openDesktopPrPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    await expect(pane.getByText('Fix authentication token refresh')).toBeVisible()
    await expect(pane.getByText('Personal')).toHaveCount(0)
    const items = fixture.replies.my_prs_list[0].items
    await emitMyPrs(page, { items: items.map((i, n) => (n ? i : { ...i, account_label: 'Work' })) })
    await expect(pane.getByText('Work', { exact: true })).toBeVisible()
  })

  test('search filters My PRs on desktop', async ({ page }) => {
    const pane = await openDesktopPrPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()

    const search = pane.getByPlaceholder(/Search title/i)
    await search.fill('authentication')
    await expect(pane.getByText('Fix authentication token refresh')).toBeVisible()
    await expect(pane.getByText('[WIP] Push notification redesign')).not.toBeVisible()
    await search.fill('zzz')
    await expect(pane.getByText('No PRs match the search.')).toBeVisible()
  })

  test('expanding a row on desktop shows MyPrDetails inline', async ({ page }) => {
    const pane = await openDesktopPrPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()

    // Click the toggle button for the action-group PR (aria-label: "Details for #101")
    const row = pane.locator('[data-my-pr-key="acme/api#101"]')
    await row.getByRole('button', { name: /Details for #101/i }).click()

    // Inline detail shows the thread's file path (unique to MyPrDetails)
    await expect(pane.getByText('src/auth/refresh.ts:42')).toBeVisible()
  })

  test('failures show above the list, not instead of it', async ({ page }) => {
    const pane = await openDesktopPrPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    await emitMyPrs(page, { failed_accounts: ['Work'], error: 'refresh_failed' })
    await expect(pane.getByText('Could not fetch from GitHub — showing the last list.')).toBeVisible()
    await expect(pane.getByText('1 account failed to load your PRs')).toBeVisible()
    await expect(pane.getByText('Fix authentication token refresh')).toBeVisible()
  })
})
