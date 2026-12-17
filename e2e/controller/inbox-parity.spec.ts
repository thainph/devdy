// Desktop parity of the web PR Inbox and GitHub Mentions panes (T4): header
// count, search, Filter & display, the right-click menus, "AI review all" and
// the Needs reply / FYI / Done tabs — and that rows a Host does not support
// stay hidden. Uses the T4-only "inbox" fixture.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

type Sent = { action: string; client_msg_id?: string; item_id?: string; category?: string; scope?: string; source_url?: string; text?: string }

async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}

async function waitSent(page: Page, match: (c: Sent) => boolean): Promise<Sent> {
  await expect.poll(async () => (await sent(page)).some(match)).toBe(true)
  return (await sent(page)).find(match)!
}

async function openPane(page: Page, hash: string, key: string, query = '') {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=inbox&layout=desktop${query}#/${hash}`)
  const pane = page.locator(`[data-pane="left"] [data-pane-key="${key}"]`)
  await expect(pane).toBeVisible()
  return pane
}

const prPane = (page: Page, query = '') => openPane(page, 'pr-inbox', 'prInbox', query)
const mentionsPane = (page: Page, query = '') => openPane(page, 'github-mentions', 'mentions', query)

// ── PR Inbox ─────────────────────────────────────────────────────────────────

test.describe('PR inbox pane', () => {
  test('count beside the title: shown of total while bots / reviewed-elsewhere PRs are hidden', async ({ page }) => {
    const pane = await prPane(page)
    await expect(pane.getByText('Add dark mode toggle to settings')).toBeVisible()
    // 6 PRs: one bot PR and one reviewed with another account are hidden.
    await expect(pane.getByTitle('4 of 6 PRs shown')).toHaveText('4 / 6')
    await expect(pane.getByText('1 PR from bots hidden')).toBeVisible()
    await expect(pane.getByText('1 PR already reviewed with another account hidden')).toBeVisible()
    await expect(pane.getByText('Update lockfile')).toHaveCount(0)
    await expect(pane.getByText('Rename settings keys')).toHaveCount(0)
  })

  test('the hidden rows\' "Show" brings bots and reviewed-elsewhere PRs back', async ({ page }) => {
    const pane = await prPane(page)
    const rows = pane.getByRole('button', { name: 'Show' })
    await rows.first().click()
    // Shown bots sit in their own group, collapsed at first (as on the desktop).
    await pane.getByRole('button', { name: /^Bots/ }).click()
    await expect(pane.getByText('Update lockfile')).toBeVisible()
    await pane.getByRole('button', { name: 'Show' }).click()
    await expect(pane.getByText('Rename settings keys')).toBeVisible()
    await expect(pane.locator('h1 + span')).toHaveText('6')
  })

  test('a group header sticks to the top edge while its rows scroll under it', async ({ page }) => {
    const pane = await prPane(page)
    await page.setViewportSize({ width: 1440, height: 340 })
    const header = pane.locator('.inbox-group-header').first()
    await expect(header).toBeVisible()
    // Scroll just past the padding above the header, with rows left below it.
    const gap = await header.evaluate((el) => {
      let box = el.parentElement!
      while (!/auto|scroll/.test(getComputedStyle(box).overflowY)) box = box.parentElement!
      box.scrollTop = el.getBoundingClientRect().top - box.getBoundingClientRect().top + 20
      return el.getBoundingClientRect().top - box.getBoundingClientRect().top
    })
    expect(Math.abs(gap)).toBeLessThan(1)
    await expect(header).toHaveAttribute('data-stuck', 'true')
  })

  test('search filters the list and offers to clear', async ({ page }) => {
    const pane = await prPane(page)
    const search = pane.getByPlaceholder('Search title, #number, repo, author…')
    await search.fill('csv')
    await expect(pane.getByText('Add CSV export')).toBeVisible()
    await expect(pane.getByText('Add dark mode toggle to settings')).toHaveCount(0)
    await expect(pane.locator('h1 + span')).toHaveText('1 / 6')
    await search.fill('nothing-matches-this')
    await pane.getByRole('button', { name: 'Clear search & filters' }).click()
    await expect(pane.getByText('Add dark mode toggle to settings')).toBeVisible()
  })

  test('Filter & display: author filter, group by repository, hide bots switch', async ({ page }) => {
    const pane = await prPane(page)
    await pane.getByRole('button', { name: 'Filter & display' }).click()
    const dlg = page.getByRole('dialog', { name: 'Filter & display' })
    await expect(dlg).toBeVisible()
    // Desktop-only settings stay out of the web modal.
    await expect(dlg.getByText(/background check/i)).toHaveCount(0)
    await expect(dlg.getByText('Hide PRs reviewed with another account')).toBeVisible()

    await dlg.getByRole('group', { name: 'Author' }).getByText('erin').click()
    await dlg.getByRole('radio', { name: 'Repository' }).click()
    await dlg.getByRole('switch', { name: 'Hide bots' }).click()
    await dlg.getByRole('button', { name: 'Close' }).last().click()

    await expect(pane.getByText('Add CSV export')).toBeVisible()
    await expect(pane.getByText('Bump dependencies')).toHaveCount(0)
    await expect(pane.getByText('Author: erin')).toBeVisible()
    await expect(pane.locator('[data-group-key]').first()).toContainText('acme/demo-app')

    // Preferences survive a reload (kept by this browser).
    await page.reload()
    await expect(pane.getByText('Author: erin')).toBeVisible()
  })

  test('an older Host without the reviewed-elsewhere list hides that switch', async ({ page }) => {
    const pane = await prPane(page, '&dropFeatures=pr_reviewed_elsewhere')
    await expect(pane.getByText(/already reviewed with another account/)).toHaveCount(0)
    await pane.getByRole('button', { name: 'Filter & display' }).click()
    const dlg = page.getByRole('dialog', { name: 'Filter & display' })
    await expect(dlg.getByText('Hide bots', { exact: true })).toBeVisible()
    await expect(dlg.getByText('Hide PRs reviewed with another account')).toHaveCount(0)
  })

  test('right-click menu of a reviewed PR: open, copy, re-review, todo, treat as bot', async ({ page }) => {
    const pane = await prPane(page)
    await pane.getByText('Add dark mode toggle to settings').click({ button: 'right' })
    for (const name of ['Open on GitHub', 'Copy link', 'Re-review', 'New todo', 'Treat octo-dev as a bot']) {
      await expect(page.getByRole('menuitem', { name })).toBeVisible()
    }
    await expect(page.getByRole('menuitem', { name: 'Add to devdy' })).toHaveCount(0)
    await page.getByRole('menuitem', { name: 'Re-review' }).click()
    const cmd = await waitSent(page, c => c.action === 'pr_review_again')
    expect(cmd.item_id).toBe('acme/website#42')
  })

  test('menu: treat the author as a bot hides the PR; undo brings it back', async ({ page }) => {
    const pane = await prPane(page)
    await pane.getByText('Add CSV export').click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Treat erin as a bot' }).click()
    await expect(pane.getByText('Add CSV export')).toHaveCount(0)
    await expect(pane.getByText('2 PRs from bots hidden')).toBeVisible()
    await pane.getByRole('button', { name: 'Show' }).first().click()
    await pane.getByRole('button', { name: /^Bots/ }).click()
    await pane.getByText('Add CSV export').click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Stop treating erin as a bot' }).click()
    await expect(pane.getByText('1 PR from bots hidden')).toHaveCount(0)
  })

  test('menu: an unmapped PR offers "Add to devdy", which opens Projects', async ({ page }) => {
    const pane = await prPane(page)
    await pane.getByText('Fix flaky CI job').click({ button: 'right' })
    await expect(page.getByRole('menuitem', { name: 'Re-review' })).toHaveCount(0)
    await page.getByRole('menuitem', { name: 'Add to devdy' }).click()
    await expect(page.locator('[data-pane-key="projects"]')).toBeVisible()
  })

  test('menu: "New todo" adds a todo linked to the PR', async ({ page }) => {
    const pane = await prPane(page)
    await pane.getByText('Bump dependencies').click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'New todo' }).click()
    const dlg = page.getByRole('dialog', { name: 'New todo' })
    await expect(dlg).toBeVisible()
    await dlg.getByRole('button', { name: 'Add todo' }).click()
    const cmd = await waitSent(page, c => c.action === 'todo_add')
    expect(cmd.source_url).toBe('https://example.test/acme/demo-app/pull/7')
    expect(cmd.client_msg_id, 'a re-send after a lost ack adds the todo once').toBeTruthy()
    expect(cmd.text).toContain('#7')
  })

  test('per-project "AI review all (N)" confirms, then starts each PR in turn', async ({ page }) => {
    const pane = await prPane(page)
    const group = pane.locator('[data-group-key]', { hasText: 'demo-app' }).first()
    await group.getByRole('button', { name: 'AI review all (2)' }).click()
    const dlg = page.getByRole('dialog', { name: 'AI review all' })
    await expect(dlg).toBeVisible()
    await dlg.getByRole('button', { name: 'Start 2 reviews' }).click()
    // In list order (newest first), one at a time.
    await expect.poll(async () => (await sent(page)).filter(c => c.action === 'pr_review_start').map(c => c.item_id))
      .toEqual(['acme/demo-app#8', 'acme/demo-app#7'])
    // The reviewed project has nothing left to start.
    const site = pane.locator('[data-group-key]', { hasText: 'website' }).first()
    await expect(site.getByRole('button', { name: /AI review all/ })).toHaveCount(0)
  })

  test('"AI review all" also starts the reviewed-elsewhere PRs it counts once they are shown', async ({ page }) => {
    const pane = await prPane(page)
    await pane.getByText('1 PR already reviewed with another account hidden').locator('..').getByRole('button', { name: 'Show' }).click()
    const group = pane.locator('[data-group-key]', { hasText: 'demo-app' }).first()
    await group.getByRole('button', { name: 'AI review all (3)' }).click()
    await page.getByRole('dialog', { name: 'AI review all' }).getByRole('button', { name: 'Start 3 reviews' }).click()
    await expect.poll(async () => (await sent(page)).filter(c => c.action === 'pr_review_start').map(c => c.item_id).sort())
      .toEqual(['acme/demo-app#10', 'acme/demo-app#7', 'acme/demo-app#8'])
  })

  test('"AI review all" stops at a dropped link with one summary error', async ({ page }) => {
    const pane = await prPane(page)
    await page.evaluate(() => {
      (window as unknown as { __controllerFake: { refuse: Record<string, string> } }).__controllerFake.refuse.pr_review_start = 'connection_lost'
    })
    const group = pane.locator('[data-group-key]', { hasText: 'demo-app' }).first()
    await group.getByRole('button', { name: 'AI review all (2)' }).click()
    await page.getByRole('dialog', { name: 'AI review all' }).getByRole('button', { name: 'Start 2 reviews' }).click()
    await expect(page.getByText('Connection to the host lost — started 0 of 2 reviews')).toHaveCount(1)
    // Only the first start was tried, and no per-PR error toasts.
    expect((await sent(page)).filter(c => c.action === 'pr_review_start')).toHaveLength(1)
    await expect(page.getByText(/Could not start review for/)).toHaveCount(0)
  })
})

// ── GitHub Mentions ──────────────────────────────────────────────────────────

test.describe('mentions pane', () => {
  test('count beside the title and the Needs reply / FYI / Done tabs', async ({ page }) => {
    const pane = await mentionsPane(page)
    await expect(pane.getByTitle('Needs your reply')).toHaveText('1')
    await expect(pane.getByText('Needs reply · 1')).toBeVisible()
    await expect(pane.getByText('FYI · 1')).toBeVisible()
    await expect(pane.getByText('Done · 1')).toBeVisible()
    await pane.getByText('FYI · 1').click()
    await expect(pane.getByText('Release notes for 2.0')).toBeVisible()
    await pane.getByText('Done · 1').click()
    await expect(pane.getByText('Docs typo')).toBeVisible()
  })

  test('search narrows every tab', async ({ page }) => {
    const pane = await mentionsPane(page)
    await pane.getByPlaceholder('Search title, repo, who tagged you…').fill('release')
    await expect(pane.getByText('Needs reply · 0')).toBeVisible()
    await expect(pane.getByText('FYI · 1')).toBeVisible()
  })

  test('menu: mark read, move to FYI, mute the repo, dismiss', async ({ page }) => {
    const pane = await mentionsPane(page)
    const card = pane.getByText('Refactor auth module')
    await card.click({ button: 'right' })
    for (const name of ['Open on GitHub', 'Mark as read', 'Copy link', 'New todo', 'Move to “FYI”', 'Move to “Done”',
      'Ignore until someone replies again', 'Not interested in this thread', 'Mute everything from acme/website']) {
      await expect(page.getByRole('menuitem', { name })).toBeVisible()
    }
    await page.getByRole('menuitem', { name: 'Mark as read' }).click()
    expect((await waitSent(page, c => c.action === 'mention_mark_read')).item_id).toBe('acct-1:thread-99')

    await card.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Move to “FYI”' }).click()
    expect((await waitSent(page, c => c.action === 'mention_set_category')).category).toBe('fyi')

    await card.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Mute everything from acme/website' }).click()
    const mute = await waitSent(page, c => c.action === 'mention_mute')
    expect([mute.item_id, mute.scope]).toEqual(['acct-1:thread-99', 'repo'])

    await card.click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Ignore until someone replies again' }).click()
    await waitSent(page, c => c.action === 'mention_dismiss')
  })

  test('menu: a mention moved by hand can go back to auto-sorting', async ({ page }) => {
    const pane = await mentionsPane(page)
    await pane.getByText('FYI · 1').click()
    await pane.getByText('Release notes for 2.0').click({ button: 'right' })
    await page.getByRole('menuitem', { name: 'Let Devdy sort it again' }).click()
    expect((await waitSent(page, c => c.action === 'mention_set_category')).category).toBe('auto')
  })

  test('Filter & display: group by, muted list with unmute; desktop-only rows left out', async ({ page }) => {
    const pane = await mentionsPane(page)
    await pane.getByRole('button', { name: 'Filter & display' }).click()
    const dlg = page.getByRole('dialog', { name: 'Filter & display' })
    await expect(dlg.getByText('acme/legacy')).toBeVisible()
    await expect(dlg.getByText(/days back|look back/i)).toHaveCount(0)
    await dlg.getByRole('button', { name: 'Unmute' }).click()
    const cmd = await waitSent(page, c => c.action === 'mention_unmute')
    expect([cmd.item_id, cmd.scope]).toEqual(['acme/legacy', 'repo'])
    await dlg.getByRole('radio', { name: 'Repository' }).click()
    await dlg.getByRole('button', { name: 'Close' }).last().click()
    await expect(pane.getByText('acme/website').first()).toBeVisible()
  })

  test('an older Host without mention_actions: no mark read, moves or mute; no unread dot', async ({ page }) => {
    const pane = await mentionsPane(page, '&dropFeatures=mention_actions')
    await pane.getByText('Refactor auth module').click({ button: 'right' })
    await expect(page.getByRole('menuitem', { name: 'Open on GitHub' })).toBeVisible()
    await expect(page.getByRole('menuitem', { name: 'Ignore until someone replies again' })).toBeVisible()
    for (const name of ['Mark as read', 'Move to “FYI”', 'Not interested in this thread']) {
      await expect(page.getByRole('menuitem', { name })).toHaveCount(0)
    }
    expect((await sent(page)).some(c => c.action === 'mention_mutes_list')).toBe(false)
  })
})
