// PR Inbox's four tabs (review / fix / waiting / ready to merge) and the
// grouping inside the three "My PRs" tabs — desktop-browser pane and phone.
// Fixture "pr-inbox-tabs": seven PRs of the user's; the "fix" tab holds three of
// project API Backend (a draft listed first), one draft of Mobile App and one of
// a repo not in devdy, across two GitHub accounts (Personal, Work).
import { expect, test, type Locator, type Page } from '@playwright/test'
import { LINK, prepare } from './helpers'

const PHONE = { width: 390, height: 844 }
const DESKTOP = { width: 1440, height: 900 }

async function seedSeen(page: Page) {
  await page.addInitScript(([key, value]) => {
    if (localStorage.getItem(key) === null) localStorage.setItem(key, value)
  }, [`devdy.controller.myPrs.seen.${LINK.host_fingerprint}`, JSON.stringify({ since: '2026-01-01T00:00:00Z', keys: {} })])
}

async function openPane(page: Page) {
  await prepare(page, { token: true })
  await page.setViewportSize(DESKTOP)
  await page.goto('/controller.html?fixture=pr-inbox-tabs&layout=desktop#/pr-inbox')
  const pane = page.locator('[data-pane="left"] [data-pane-key="prInbox"]')
  await expect(pane).toBeVisible()
  return pane
}

/** Group headers of the list shown, as "name count". */
async function headers(pane: Locator): Promise<string[]> {
  return pane.locator('.inbox-group-header button[aria-expanded]').evaluateAll(els =>
    els.map(el => [...el.children]
      .filter(c => c.tagName === 'SPAN')
      .map(c => (c.textContent ?? '').trim())
      .join(' ')))
}

async function setGroupBy(page: Page, pane: Locator, name: string) {
  await pane.getByRole('button', { name: 'Filter & display' }).click()
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('radio', { name }).click()
  await dialog.getByRole('button', { name: 'Close' }).last().click()
  await expect(dialog).toHaveCount(0)
}

test.describe('PR Inbox tabs — desktop pane', () => {
  test('opens on the review tab, also after a My PRs tab was chosen', async ({ page }) => {
    const pane = await openPane(page)
    const review = pane.getByRole('button', { name: /^Needs my review/ })
    await expect(review).toHaveAttribute('aria-pressed', 'true')
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    await expect(pane.getByRole('button', { name: /^Needs my fixes/ })).toHaveAttribute('aria-pressed', 'true')
    await page.reload()
    await expect(review).toHaveAttribute('aria-pressed', 'true')
  })

  test('counts per tab; the fix tab groups by project, biggest first, not in devdy last, drafts last', async ({ page }) => {
    await seedSeen(page)
    const pane = await openPane(page)
    await expect(pane.getByRole('button', { name: /^Needs my fixes · 5/ })).toBeVisible()
    await expect(pane.getByRole('button', { name: /^Waiting for review · 1/ })).toBeVisible()
    await expect(pane.getByRole('button', { name: /^Ready to merge · 1/ })).toBeVisible()

    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    await expect.poll(() => headers(pane)).toEqual([
      'API Backend 3 1 new response 1 CI failed',
      'Mobile App 1',
      'Not in devdy 1',
    ])
    const api = pane.locator('[data-my-pr-group="project:API Backend"] [data-my-pr-key]')
    await expect.poll(() => api.evaluateAll(els => els.map(el => el.getAttribute('data-my-pr-key'))))
      .toEqual(['acme/api#101', 'acme/api#140', 'acme/api#130'])

    // A group collapses from its header.
    await pane.getByRole('button', { name: /^API Backend 3/ }).click()
    await expect(api).toHaveCount(0)
  })

  test('group by repository, account or nothing: one choice for the three tabs, kept', async ({ page }) => {
    const pane = await openPane(page)
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    // Two accounts: the rows name theirs.
    await expect(pane.getByText('Work', { exact: true })).toHaveCount(1)

    await setGroupBy(page, pane, 'Repository')
    await expect.poll(() => headers(pane)).toEqual(['acme/api 3 1 CI failed', 'acme/mobile 1', 'other/tool 1'])
    await pane.getByRole('button', { name: /^Ready to merge/ }).click()
    await expect.poll(() => headers(pane)).toEqual(['acme/website 1'])

    await setGroupBy(page, pane, 'GitHub account')
    await expect.poll(() => headers(pane)).toEqual(['Personal 1'])
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    await expect.poll(() => headers(pane)).toEqual([
      'Personal 4 1 CI failed',
      'Work 1',
    ])
    // The account is the group's name: the rows leave it out.
    await expect(pane.getByText('Work', { exact: true })).toHaveCount(1)
    await expect(pane.locator('[data-my-pr-group="account:Work"] [data-my-pr-key]')).toHaveCount(1)

    await setGroupBy(page, pane, 'None')
    await expect.poll(() => headers(pane)).toEqual([])
    await expect(pane.locator('[data-my-pr-key]')).toHaveCount(5)

    await page.reload()
    await pane.getByRole('button', { name: /^Needs my fixes/ }).click()
    await expect(pane.locator('[data-my-pr-key]')).toHaveCount(5)
    await expect.poll(() => headers(pane)).toEqual([])
  })

  test('the review tab still groups by project', async ({ page }) => {
    const pane = await openPane(page)
    await expect(pane.getByRole('button', { name: /^Needs my review/ })).toHaveAttribute('aria-pressed', 'true')
    await pane.getByRole('button', { name: 'Filter & display' }).click()
    await expect(page.getByRole('dialog').getByRole('radio', { name: 'Project' }).first()).toHaveAttribute('aria-checked', 'true')
  })
})

test.describe('PR Inbox tabs — phone', () => {
  test.use({ viewport: PHONE })

  test('short tab labels, and the fix tab grouped by project with the summary pill', async ({ page }) => {
    await seedSeen(page)
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=pr-inbox-tabs')
    await page.getByRole('tab', { name: 'PRs' }).click()
    await expect(page.getByRole('button', { name: /^Review( \d+)?$/ })).toHaveAttribute('aria-pressed', 'true')
    await page.getByRole('button', { name: /^Fix/ }).click()

    const groups = page.locator('[data-my-pr-group]')
    await expect(groups).toHaveCount(3)
    await expect(groups.nth(0).getByRole('button').first()).toHaveText(/API Backend\s*3\s*1 new response · 1 CI failed/)
    await expect(groups.nth(1).getByRole('button').first()).toHaveText(/Mobile App\s*1/)
    await expect(groups.nth(2).getByRole('button').first()).toHaveText(/Not in devdy\s*1/)
    // Drafts last inside their group.
    const titles = groups.nth(0).locator('.ui-card > button .line-clamp-2')
    await expect(titles).toHaveText(['Fix authentication token refresh', 'Retry webhooks on timeout', '[WIP] Rate limiter rewrite'])
  })
})
