// The desktop layout's History head over the fake Host (`runfetch` fixture: the
// run-menu Host plus host feature `run_fetch`): the desktop's "+ New session"
// split button and its menu, and "Fetch Issue / PR" — paste a link, see what
// it names, fetch, the created run opens.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const RUN = '/controller.html?fixture=runfetch&layout=desktop#/p/proj-demo/run/run-alpha'

type Sent = { action: string; project_id?: string; source_url?: string; client_msg_id?: string; linked_issue?: number }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}
async function refuse(page: Page, action: string, reason: string | null): Promise<void> {
  await page.evaluate(
    ([a, r]) => {
      const fake = (window as unknown as { __controllerFake: { refuse: Record<string, string> } }).__controllerFake
      if (r) fake.refuse[a!] = r
      else delete fake.refuse[a!]
    },
    [action, reason],
  )
}

const rail = (page: Page) => page.locator('[data-pane="left"] .run-history')
const panel = (page: Page) => page.getByRole('dialog', { name: 'Fetch Issue / PR' })

async function openRun(page: Page, url = RUN): Promise<void> {
  await prepare(page, { token: true })
  await page.goto(url)
  await expect(rail(page)).toBeVisible()
}

async function openFetch(page: Page): Promise<void> {
  await rail(page).getByRole('button', { name: 'More options' }).click()
  await page.getByRole('menuitem', { name: 'Fetch Issue / PR' }).click()
  await expect(panel(page)).toBeVisible()
  // The harness's fixed clock stops Vue's second click listener on the same
  // event (the menu's close-on-click): close the menu as the keyboard does.
  if (await page.getByRole('menu').isVisible()) await page.keyboard.press('Escape')
  await expect(page.getByRole('menu')).toBeHidden()
  await expect(panel(page)).toBeVisible()
}

test.use({ viewport: { width: 1440, height: 900 } })

test('the head is the desktop split button: Create, then List, then Clear all', async ({ page }) => {
  await openRun(page)
  await expect(rail(page).getByRole('heading', { name: 'History' })).toBeVisible()
  await rail(page).getByRole('button', { name: 'More options' }).click()
  const items = page.getByRole('menuitem')
  await expect(items).toHaveText([/New session/, /Fetch Issue \/ PR/, /Re-sort/, /Hide the list/, /Clear all/])
  // The web list always sorts live: nothing to re-sort, as the desktop shows it then.
  await expect(items.filter({ hasText: 'Re-sort' })).toBeDisabled()
  await expect(page.getByText('Create', { exact: true })).toBeVisible()
  await expect(page.getByText('List', { exact: true })).toBeVisible()
})

test('fetch a PR from its link: echo, then the Host creates the run, which opens', async ({ page }) => {
  await openRun(page)
  await openFetch(page)
  await expect.poll(async () => (await sent(page)).find((c) => c.action === 'run_fetch_repos')).toMatchObject({ project_id: 'proj-demo' })
  const p = panel(page)
  await expect(p.getByRole('button', { name: 'Fetch Issue / PR' })).toBeDisabled()
  await p.getByPlaceholder('Paste an issue or PR URL').fill('https://github.com/Acme/Web/pull/42')
  await expect(p).toContainText('PR #42 · web')
  await p.getByRole('button', { name: 'Fetch PR' }).click()
  await expect.poll(async () => (await sent(page)).find((c) => c.action === 'run_fetch')).toMatchObject({
    project_id: 'proj-demo',
    source_url: 'https://github.com/Acme/Web/pull/42',
    client_msg_id: expect.any(String),
  })
  const cmd = (await sent(page)).find((c) => c.action === 'run_fetch')!
  expect(cmd.linked_issue).toBeUndefined()
  await expect(panel(page)).toBeHidden()
  await expect(page).toHaveURL(/#\/p\/proj-demo\/run\/run-fetched$/)
})

test('a GitLab issue link resolves through its subgroups', async ({ page }) => {
  await openRun(page)
  await openFetch(page)
  const p = panel(page)
  await p.getByPlaceholder('Paste an issue or PR URL').fill('https://gitlab.com/acme/platform/api/-/issues/5')
  await expect(p).toContainText('Issue #5 · api')
  await p.getByPlaceholder('Paste an issue or PR URL').press('Enter')
  await expect.poll(async () => (await sent(page)).find((c) => c.action === 'run_fetch')?.source_url).toBe(
    'https://gitlab.com/acme/platform/api/-/issues/5',
  )
})

test('a repo outside the project and a bare number are refused before sending', async ({ page }) => {
  await openRun(page)
  await openFetch(page)
  const p = panel(page)
  const input = p.getByPlaceholder('Paste an issue or PR URL')
  await input.fill('https://github.com/other/repo/issues/3')
  await expect(p).toContainText("other/repo is not one of this project's repositories.")
  await input.fill('#42')
  await input.press('Enter')
  await expect(p).toContainText('Paste a full issue or PR URL')
  expect((await sent(page)).some((c) => c.action === 'run_fetch')).toBe(false)
})

test('a PR without a linked issue asks for one, then fetches with it', async ({ page }) => {
  await openRun(page)
  await refuse(page, 'run_fetch', 'no_linked_issue')
  await openFetch(page)
  const p = panel(page)
  await p.getByPlaceholder('Paste an issue or PR URL').fill('https://github.com/acme/web/pull/42')
  await p.getByRole('button', { name: 'Fetch PR' }).click()
  await expect(p).toContainText("PR body doesn't reference an issue")
  await refuse(page, 'run_fetch', null)
  await p.getByPlaceholder('Linked issue # (e.g. 42)').fill('7')
  await p.getByRole('button', { name: 'Fetch with linked issue' }).click()
  await expect.poll(async () => (await sent(page)).filter((c) => c.action === 'run_fetch').at(-1)).toMatchObject({ linked_issue: 7 })
  await expect(page).toHaveURL(/run-fetched$/)
})

test('no linked account on the Host: a friendly error, the panel stays', async ({ page }) => {
  await openRun(page)
  await refuse(page, 'run_fetch', 'no_account')
  await openFetch(page)
  const p = panel(page)
  await p.getByPlaceholder('Paste an issue or PR URL').fill('https://github.com/acme/web/issues/9')
  await p.getByRole('button', { name: 'Fetch Issue' }).click()
  await expect(p).toContainText('No GitHub / GitLab account with a token is linked to this project')
  await expect(page).toHaveURL(/run-alpha$/)
})

for (const [code, text] of [
  ['fetch_not_found', "Issue / PR not found, or the project's account has no access to it."],
  ['fetch_auth', 'The token was refused — check the account in Settings on the desktop.'],
  ['fetch_forbidden', 'The token has no access to this repository'],
  ['fetch_rate_limited', 'GitHub / GitLab rate limit reached'],
  ['fetch_network', 'Could not reach GitHub / GitLab from the desktop'],
  ['fetch_failed', 'GitHub / GitLab could not return this issue / PR'],
] as const) {
  test(`a provider failure (${code}) reads as its own message`, async ({ page }) => {
    await openRun(page)
    await refuse(page, 'run_fetch', code)
    await openFetch(page)
    const p = panel(page)
    await p.getByPlaceholder('Paste an issue or PR URL').fill('https://github.com/acme/web/pull/42')
    await p.getByRole('button', { name: 'Fetch PR' }).click()
    await expect(p).toContainText(text)
    await expect(p).not.toContainText(code)
    await expect(page).toHaveURL(/run-alpha$/)
  })
}

test('Esc and ✕ close the panel', async ({ page }) => {
  await openRun(page)
  await openFetch(page)
  await panel(page).getByPlaceholder('Paste an issue or PR URL').press('Escape')
  await expect(panel(page)).toBeHidden()
  await openFetch(page)
  await panel(page).getByRole('button', { name: 'Close' }).click()
  await expect(panel(page)).toBeHidden()
})

test('an older Host without run_fetch: no Fetch item', async ({ page }) => {
  await openRun(page, RUN.replace('fixture=runfetch', 'fixture=runfetch&dropFeatures=run_fetch'))
  await rail(page).getByRole('button', { name: 'More options' }).click()
  await expect(page.getByRole('menuitem', { name: 'New session' })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: 'Fetch Issue / PR' })).toHaveCount(0)
})
