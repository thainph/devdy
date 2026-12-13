// The phone layout's navigation: one sideways-scrolling tab bar (no More
// sheet), the Project tab's list → a project's Sessions / Setting with Back one
// level at a time, and the Setting tab's global settings.
// Fixture: fixtures/phone-tabbar.json — the default Host plus one project's switches.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare, sentActions } from './helpers'

test.use({ viewport: PHONE })

async function open(page: Page): Promise<void> {
  await prepare(page, { token: true })
  await page.goto('/controller.html?fixture=phone-tabbar')
  await expect(page.getByText('Add pagination to the orders API').first()).toBeVisible()
}

const scroller = (page: Page) => page.getByRole('tablist')
const header = (page: Page) => page.locator('header').first()
const card = (page: Page, name: string) => page.locator('[data-project-card]').filter({ hasText: name })

test('every screen has a tab; the bar scrolls the selected one to the middle', async ({ page }) => {
  await open(page)
  await expect(page.getByRole('tab', { name: 'More' })).toHaveCount(0)
  await expect(page.getByRole('tab', { name: 'Sessions' })).toHaveCount(0)
  const ids = await scroller(page).locator('[role="tab"]').evaluateAll((els) => els.map((e) => e.getAttribute('data-tab')))
  expect(ids).toEqual(['inbox', 'project', 'pr', 'mentions', 'todo', 'note', 'slack', 'radar', 'processes', 'settings'])

  // More tabs than fit: only the right edge fades at first.
  const bar = scroller(page)
  expect(await bar.evaluate((el) => el.scrollWidth > el.clientWidth)).toBe(true)
  await expect(bar).toHaveClass(/fade-r/)
  await expect(bar).not.toHaveClass(/fade-l/)

  const notes = page.getByRole('tab', { name: 'Notes' })
  await notes.click()
  await expect(notes).toHaveAttribute('aria-selected', 'true')
  // Centred (once the smooth scroll settles), both edges fading.
  await expect
    .poll(async () => {
      const box = await notes.boundingBox()
      const frame = await bar.boundingBox()
      return box && frame ? Math.abs(box.x + box.width / 2 - (frame.x + frame.width / 2)) : Infinity
    })
    .toBeLessThan(2)
  await expect(bar).toHaveClass(/fade-l/)
  await expect(bar).toHaveClass(/fade-r/)

  // The last tab: scrolled to the end, only the left edge fades.
  await page.getByRole('tab', { name: 'Setting' }).click()
  await expect.poll(() => bar.evaluate((el) => el.scrollWidth - el.clientWidth - el.scrollLeft)).toBeLessThan(1)
  await expect(bar).not.toHaveClass(/fade-r/)

  await page.getByRole('tab', { name: 'Inbox' }).click()
  await expect.poll(() => bar.evaluate((el) => el.scrollLeft)).toBe(0)
  await expect(bar).not.toHaveClass(/fade-l/)
})

test('Project → Sessions: open a session, Back returns to the project, then to the list', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Project' }).click()
  await expect(header(page)).toContainText('Projects')
  // A card per project with its path and running count; the search narrows them.
  await expect(card(page, 'demo-app')).toContainText('/work/demo-app')
  await expect(card(page, 'demo-app')).toContainText('1 running')
  await page.getByRole('searchbox').fill('webs')
  await expect(card(page, 'demo-app')).toHaveCount(0)
  await expect(card(page, 'website')).toHaveCount(1)
  await page.getByRole('searchbox').fill('')

  await card(page, 'website').getByRole('button', { name: 'Sessions' }).click()
  await expect(header(page)).toContainText('Sessions')
  await expect(header(page)).toContainText('website')
  await expect(page.getByText('Upgrade the build toolchain')).toBeVisible()
  // Only this project's sessions.
  await expect(page.getByText('Add pagination to the orders API')).toHaveCount(0)

  await page.getByText('Review PR #42').click()
  await expect(page.getByRole('tablist')).toHaveCount(0)
  await page.goBack()
  await expect(header(page)).toContainText('Sessions')
  await expect(header(page)).toContainText('website')

  // "+" starts a new session in this project; its Back returns here too.
  await header(page).getByRole('button', { name: 'New session' }).click()
  await expect(page.getByRole('tablist')).toHaveCount(0)
  await page.goBack()
  await expect(header(page)).toContainText('website')

  await header(page).getByRole('button', { name: 'Back' }).click()
  await expect(header(page)).toContainText('Projects')
  await expect(card(page, 'website')).toBeVisible()
})

test('Project → Setting → a section: Back one level at a time; the tab pops to the list', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Project' }).click()
  await card(page, 'demo-app').getByRole('button', { name: 'Setting' }).click()
  await expect(header(page)).toContainText('Setting')
  await expect(header(page)).toContainText('demo-app')
  await expect(page.locator('[data-project-section="skill"]')).toContainText('1/2')
  expect(await sentActions(page)).toContain('project_toggles_get')

  await page.locator('[data-project-section="skill"]').click()
  await expect(header(page)).toContainText('Skills')
  await expect(header(page)).toContainText('demo-app')
  await expect(page.getByRole('switch', { name: 'Turn off git-flow' })).toBeVisible()
  await page.getByRole('switch', { name: 'Turn on fe-ui-consistency' }).click()
  expect(await sentActions(page)).toContain('project_toggle_set')

  // The header's Back: the section → the menu.
  await header(page).getByRole('button', { name: 'Back' }).click()
  await expect(page.locator('[data-project-section="github"]')).toBeVisible()
  // The hardware / gesture Back: the menu → the list.
  await page.goBack()
  await expect(header(page)).toContainText('Projects')

  // Tapping the Project tab again from inside pops to the list.
  await card(page, 'demo-app').getByRole('button', { name: 'Setting' }).click()
  await page.locator('[data-project-section="github"]').click()
  await expect(page.getByText('Default account')).toBeVisible()
  await page.getByRole('tab', { name: 'Project' }).click()
  await expect(header(page)).toContainText('Projects')
  await expect(card(page, 'demo-app')).toBeVisible()
})

test('the Setting tab holds the global settings only', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Setting' }).click()
  await expect(page.getByText('This device', { exact: true })).toBeVisible()
  await expect(page.getByText('Working hours', { exact: false }).first()).toBeVisible()
  await expect(page.getByRole('button', { name: 'Disconnect' })).toBeVisible()
  await expect(page.locator('[data-project-section]')).toHaveCount(0)

  await page.locator('[data-settings-row="language"]').click()
  await expect(page.locator('[data-language-option="vi"]')).toBeVisible()
  await page.goBack()
  await expect(page.getByText('This device', { exact: true })).toBeVisible()
})

const group = (page: Page, key: string) => page.locator(`[data-group="${key}"]`)
const groupHeader = (page: Page, key: string) => group(page, key).getByRole('button').first()

test('Project → Sessions: no filter chips; status labels, unread dot and pin in the Host order', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Project' }).click()
  await card(page, 'website').getByRole('button', { name: 'Sessions' }).click()
  await expect(page.getByRole('button', { name: /^All/ })).toHaveCount(0)
  await expect(page.getByRole('button', { name: /^Running \(/ })).toHaveCount(0)
  await expect(page.getByRole('searchbox')).toBeVisible()

  const rows = page.getByRole('main').locator('button[title="Open run"]')
  // The desktop's order as the Host sends it (pinned first), never re-sorted.
  await expect(rows).toHaveCount(2)
  await expect(rows.nth(0)).toContainText('Review PR #42')
  await expect(rows.nth(0).getByLabel('Pinned')).toBeVisible()
  await expect(rows.nth(0).locator('[data-run-status]')).toHaveCount(0)
  await expect(rows.nth(1)).toContainText('Upgrade the build toolchain')
  await expect(rows.nth(1).locator('[data-run-status]')).toHaveText('Failed')
  await expect(rows.nth(1).locator('[data-unread]')).toBeVisible()

  await header(page).getByRole('button', { name: 'Back' }).click()
  await card(page, 'demo-app').getByRole('button', { name: 'Sessions' }).click()
  await expect(page.getByRole('main').locator('[data-run-status]').first()).toHaveText('Awaiting approval')
})

test('PR: every project at once, grouped like the desktop, collapsed groups kept on the device', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'PRs' }).click()
  // No project picker in the header.
  await expect(header(page).getByRole('button')).toHaveCount(1) // Refresh only
  await expect(group(page, 'project:proj-demo')).toBeVisible()
  await expect(groupHeader(page, 'project:proj-demo')).toContainText('demo-app')
  await expect(groupHeader(page, 'project:proj-demo')).toContainText('1 to do')
  await expect(groupHeader(page, 'project:__unmapped__')).toContainText('Not in devdy')
  const keys = await page.locator('[data-group]').evaluateAll((els) => els.map((e) => e.getAttribute('data-group')))
  expect(keys.at(-1)).toBe('project:__unmapped__')

  // Collapse demo-app: its rows hide, and stay hidden after a reload.
  await expect(page.getByText('Fix flaky login test')).toBeVisible()
  await groupHeader(page, 'project:proj-demo').click()
  await expect(groupHeader(page, 'project:proj-demo')).toHaveAttribute('aria-expanded', 'false')
  await expect(page.getByText('Fix flaky login test')).toBeHidden()
  await page.reload()
  await expect(page.getByText('Add pagination to the orders API').first()).toBeVisible()
  await page.getByRole('tab', { name: 'PRs' }).click()
  await expect(groupHeader(page, 'project:proj-demo')).toHaveAttribute('aria-expanded', 'false')
  await groupHeader(page, 'project:proj-demo').click()
  await expect(page.getByText('Fix flaky login test')).toBeVisible()

  // Bot PRs never show: no switch, no Bots group, not in the counts nor the tab badge.
  await expect(page.getByText(/Hide bots/)).toHaveCount(0)
  await expect(group(page, 'project:__bots__')).toHaveCount(0)
  await expect(page.getByText('Bump dependencies')).toHaveCount(0)
  // To review: #42 (new commits), #9 and the unmapped landing#3 — the bot's #7 is not one.
  await expect(page.getByRole('button', { name: /^To review/ })).toContainText('3')
  // The badge counts the mapped ones still to review (#42, #9), bots left out.
  await expect(page.getByRole('tab', { name: 'PRs' })).toContainText('2')
})

test('Slack: no filter; every thread grouped by project, newest first, no project last', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Slack' }).click()
  await expect(groupHeader(page, 'project:proj-demo')).toContainText('3 new')
  await expect(page.locator('.ui-segmented')).toHaveCount(0)
  await expect(page.locator('[data-group]')).toHaveCount(2)
  const keys = await page.locator('[data-group]').evaluateAll((els) => els.map((e) => e.getAttribute('data-group')))
  expect(keys).toEqual(['project:proj-demo', 'project:__none__'])
  // Read threads show too, the newest update first.
  const titles = group(page, 'project:proj-demo').locator('button.min-h-16')
  await expect(titles).toHaveCount(2)
  await expect(titles.nth(0)).toContainText('Orders API timeout')
  await expect(titles.nth(1)).toContainText('Release checklist')
  await expect(group(page, 'project:__none__')).toContainText('Holiday schedule')
})

test('Todo: grouped by project with the overdue pill, no project last; "+" asks for the project', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Todo' }).click()
  await expect(page.getByText('Write release notes')).toBeVisible()
  const keys = await page.locator('[data-group]').evaluateAll((els) => els.map((e) => e.getAttribute('data-group')))
  expect(keys).toEqual(['project:proj-demo', 'project:__none__'])
  await expect(groupHeader(page, 'project:proj-demo')).toContainText('1 overdue')
  await expect(groupHeader(page, 'project:__none__')).toContainText('No project')
  await expect(groupHeader(page, 'project:__none__')).not.toContainText('overdue')

  await groupHeader(page, 'project:proj-demo').click()
  await expect(page.getByText('Write release notes')).toBeHidden()
  await expect(page.getByText('Plan the next sprint')).toBeVisible()

  // The Today / Upcoming / Done filter stays.
  await expect(page.getByRole('group', { name: 'Filter todos' }).or(page.locator('.ui-segmented')).first()).toBeVisible()

  await page.getByRole('button', { name: 'New todo' }).click()
  const picker = page.getByRole('dialog')
  await expect(picker.getByRole('button', { name: 'No project' })).toBeVisible()
  await picker.getByRole('button', { name: /website/ }).click()
  await expect(page.getByRole('tablist')).toHaveCount(0)
  await expect(page.getByText('website').first()).toBeVisible()
})

test('Radar: projects group the milestones and the issues; no by-person switch', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Radar' }).click()
  await expect(page.getByRole('button', { name: 'By person' })).toHaveCount(0)
  await expect(groupHeader(page, 'milestone:project:proj-demo')).toContainText('demo-app')
  await expect(groupHeader(page, 'milestone:project:proj-site')).toContainText('1 late')
  // A milestone still opens into its issues.
  await group(page, 'milestone:project:proj-site').getByRole('button', { name: /Launch/ }).click()
  await expect(page.getByText('Migrate the contact form')).toBeVisible()

  await page.getByRole('button', { name: 'Issue', exact: true }).click()
  await expect(groupHeader(page, 'issue:project:proj-site')).toContainText('1 late')
  await expect(group(page, 'issue:project:proj-demo')).toContainText('Replace JWT with session tokens')
  await groupHeader(page, 'issue:project:proj-demo').click()
  await expect(page.getByText('Replace JWT with session tokens')).toBeHidden()
})

test('"+" sits in the header on every list that has one; no floating button', async ({ page }) => {
  await open(page)
  await expect(header(page).getByRole('button', { name: 'New session' })).toBeVisible()
  await expect(page.locator('main').getByRole('button', { name: 'New session' })).toHaveCount(0)
  for (const [tab, label] of [['Todo', 'New todo'], ['Notes', 'New note']] as const) {
    await page.getByRole('tab', { name: tab }).click()
    await expect(header(page).getByRole('button', { name: label })).toBeVisible()
    await expect(page.getByRole('button', { name: label })).toHaveCount(1)
  }
  // Inbox "+": the project picker, then a new session draft.
  await page.getByRole('tab', { name: 'Inbox' }).click()
  await header(page).getByRole('button', { name: 'New session' }).click()
  await page.getByRole('dialog').getByRole('button', { name: /website/ }).click()
  await expect(page.getByRole('tablist')).toHaveCount(0)
})

test('Radar and Processes refresh from the header; the titles are the tab labels', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Radar' }).click()
  await expect(header(page)).toHaveText(/^Radar/)
  const radarRefresh = header(page).getByRole('button', { name: 'Refresh' })
  await expect(radarRefresh).toBeEnabled()
  const before = (await sentActions(page)).filter((a) => a === 'radar_list').length
  await radarRefresh.click()
  await expect.poll(async () => (await sentActions(page)).filter((a) => a === 'radar_list').length).toBe(before + 1)
  await expect(radarRefresh).toBeEnabled()
  // The mode switch is the shared segmented control.
  await expect(page.locator('.ui-segmented').getByRole('button', { name: 'Issue' })).toBeVisible()

  await page.getByRole('tab', { name: 'Processes' }).click()
  await expect(page.locator('main').getByRole('button', { name: 'Refresh' })).toHaveCount(0)
  const procRefresh = header(page).getByRole('button', { name: 'Refresh' })
  await procRefresh.click()
  await expect.poll(async () => (await sentActions(page)).filter((a) => a === 'list_processes').length).toBeGreaterThan(1)
  await expect(procRefresh).toBeEnabled()

  await page.getByRole('tab', { name: 'PRs' }).click()
  await expect(header(page)).toHaveText(/^PRs/)
  await page.getByRole('tab', { name: 'Mentions' }).click()
  await expect(header(page)).toHaveText(/^Mentions/)
})

test('Slack search narrows the threads by title or channel', async ({ page }) => {
  await open(page)
  await page.getByRole('tab', { name: 'Slack' }).click()
  await expect(page.getByText('Orders API timeout')).toBeVisible()
  await page.getByRole('searchbox').fill('holiday')
  await expect(page.getByText('Holiday schedule')).toBeVisible()
  await expect(page.getByText('Orders API timeout')).toHaveCount(0)
  await page.getByRole('searchbox').fill('eng-incidents')
  await expect(page.locator('[data-group]')).toHaveCount(2)
  await page.getByRole('searchbox').fill('nothing like this')
  await expect(page.getByText('No thread matches that.')).toBeVisible()
})
