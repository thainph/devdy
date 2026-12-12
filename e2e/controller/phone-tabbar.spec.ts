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
