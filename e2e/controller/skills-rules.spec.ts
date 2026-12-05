// The Skills and Rules screens on a Host with `skills_rules` (fixture
// skills-rules): the sidebar rows (hidden on an older Host), the desktop's
// list / detail / group manager over the Host's library actions, a skill's
// extra files (read-only, as on the desktop), create / save / apply / export,
// and the browser's Import.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const leftPane = (page: Page) => page.locator('[data-pane="left"]')
const skillsPane = (page: Page) => leftPane(page).getByTestId('skills-pane')
const rulesPane = (page: Page) => leftPane(page).getByTestId('rules-pane')
const sidebarRow = (page: Page, name: string) =>
  page.locator('.app-sidebar a, .app-sidebar button', { hasText: new RegExp(`^\\s*${name}\\s*$`) }).first()
const dialog = (page: Page) => page.locator('.ui-modal')

type Fake = { sent: Record<string, unknown>[] }

async function sent(page: Page, action: string): Promise<Record<string, unknown>[]> {
  return page.evaluate(
    (a) => (window as unknown as { __controllerFake: Fake }).__controllerFake.sent.filter((c) => c.action === a),
    action,
  )
}

async function open(page: Page, hash: string, query = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=skills-rules&layout=desktop${query}#${hash}`)
}

test('the sidebar has Skills and Rules only when the Host serves them', async ({ page }) => {
  await open(page, '/dashboard')
  await expect(sidebarRow(page, 'Skills')).toBeVisible()
  await expect(sidebarRow(page, 'Rules')).toBeVisible()
  await sidebarRow(page, 'Rules').click()
  await expect(rulesPane(page).getByText('commit-style')).toBeVisible()
  await expect(page).toHaveURL(/#\/rules$/)

  await open(page, '/dashboard', '&dropFeatures=skills_rules')
  // The Projects row may carry a conflicts badge ("Projects 3"): match its link.
  await expect(page.locator('.app-sidebar a[href="#/projects"]')).toBeVisible()
  await expect(sidebarRow(page, 'Skills')).toHaveCount(0)
  await expect(sidebarRow(page, 'Rules')).toHaveCount(0)
  // A deep link on an older Host says why instead of failing.
  await open(page, '/skills', '&dropFeatures=skills_rules')
  await expect(skillsPane(page)).toContainText('Update Devdy on the Host')
  expect(await sent(page, 'library_list')).toHaveLength(0)
})

test('Skills: the list, a skill with its files read-only, and no Finder on the web', async ({ page }) => {
  await open(page, '/skills')
  const pane = skillsPane(page)
  await expect(pane.getByText('git-flow')).toBeVisible()
  await expect(pane.getByText('pr-review')).toBeVisible()
  // The group filter and the target badge, as on the desktop.
  await expect(pane.getByText('Claude', { exact: true })).toBeVisible()
  expect((await sent(page, 'library_list'))[0].patch).toEqual({ kind: 'skill' })

  await pane.getByText('git-flow').click()
  await expect(page).toHaveURL(/#\/skills\?id=s1$/)
  await expect(pane.getByPlaceholder('my-skill')).toHaveValue('git-flow')
  await expect(pane.getByRole('button', { name: 'references/commands.md' })).toBeVisible()
  await pane.getByRole('button', { name: 'references/commands.md' }).click()
  await expect(pane.getByText('git flow feature start <name>')).toBeVisible()
  await expect(pane.getByText('Read-only', { exact: true })).toBeVisible()
  expect((await sent(page, 'skill_file_read'))[0]).toMatchObject({ item_id: 's1', path: 'references/commands.md' })
  await expect(pane.getByRole('button', { name: 'Open in Finder' })).toHaveCount(0)

  await pane.getByRole('button', { name: 'More actions' }).click()
  await expect(page.getByRole('menuitem', { name: 'Open in Finder' })).toHaveCount(0)
  await expect(page.getByRole('menuitem', { name: 'Export ZIP' })).toBeVisible()
})

test('Skills: create, apply to all projects and export', async ({ page }) => {
  await open(page, '/skills')
  const pane = skillsPane(page)
  await expect(pane.getByText('git-flow')).toBeVisible()

  // + New: the desktop's draft, saved through library_create.
  await pane.getByRole('button', { name: 'New', exact: true }).first().click()
  await expect(page).toHaveURL(/#\/skills\?new=1$/)
  await pane.getByPlaceholder('my-skill').fill('my-skill')
  await pane.getByPlaceholder('What this skill does and when to use it').fill('What it does')
  await pane.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  const [create] = await sent(page, 'library_create')
  expect(create.client_msg_id).toBeTruthy()
  expect(create.patch).toMatchObject({ kind: 'skill', name: 'my-skill', description: 'What it does', target: 'both' })
  await expect(page).toHaveURL(/#\/skills\?id=s-new$/)

  // Apply to all projects: the desktop's confirm, then its toast.
  await pane.getByText('git-flow').click()
  await expect(pane.getByPlaceholder('my-skill')).toHaveValue('git-flow')
  await pane.getByRole('button', { name: 'More actions' }).click()
  await page.getByRole('menuitem', { name: 'Apply to all projects' }).click()
  await page.getByRole('button', { name: 'Apply', exact: true }).click()
  await expect(page.getByText('Applied "git-flow" to 2 projects.')).toBeVisible()
  expect((await sent(page, 'library_apply_all'))[0]).toMatchObject({ item_id: 's1', patch: { kind: 'skill' } })

  // Export: the Host's ZIP as a browser download.
  await pane.getByRole('button', { name: 'More actions' }).click()
  const download = page.waitForEvent('download')
  await page.getByRole('menuitem', { name: 'Export ZIP' }).click()
  expect((await download).suggestedFilename()).toBe('git-flow.zip')
})

test('Skills: the group manager edits a group and its members', async ({ page }) => {
  await open(page, '/skills')
  const pane = skillsPane(page)
  await expect(pane.getByText('git-flow')).toBeVisible()
  await pane.getByRole('button', { name: 'More options' }).click()
  await page.getByRole('menuitem', { name: 'Skill groups' }).click()
  await expect(dialog(page)).toBeVisible()
  await expect(dialog(page).getByText('Review', { exact: true })).toBeVisible()
  await expect.poll(async () => (await sent(page, 'library_group_members_get'))[0]?.item_id).toBe('g1')
  await expect(dialog(page).getByRole('checkbox', { name: /git-flow/ })).toBeChecked()
  await dialog(page).getByText('pr-review', { exact: true }).click()
  await dialog(page).getByRole('button', { name: 'Save group' }).click()
  await expect(page.getByText(/Group saved|propagated/)).toBeVisible()
  const [set] = await sent(page, 'library_group_members_set')
  expect(set).toMatchObject({ item_id: 'g1', item_ids: ['s1', 's2'], patch: { kind: 'skill' } })
  expect((await sent(page, 'library_group_update'))[0].patch).toMatchObject({ kind: 'skill', name: 'Core' })

  // Enable for all projects: the failure names the project, its detail stays on the Host.
  await dialog(page).getByRole('button', { name: 'Enable group for all projects' }).click()
  await page.getByRole('button', { name: 'Apply', exact: true }).click()
  await expect(page.getByText(/• website: see the Devdy app on the Host/)).toBeVisible()
  expect((await sent(page, 'library_group_apply_all'))[0]).toMatchObject({ item_id: 'g1', patch: { kind: 'skill' } })
})

test('Rules: edit and save a rule, import a .md from the browser', async ({ page }) => {
  await open(page, '/rules?id=r1')
  const pane = rulesPane(page)
  await expect(pane.getByRole('textbox', { name: 'Name' })).toHaveValue('commit-style')
  const description = pane.getByRole('textbox', { name: 'Description' })
  await description.fill('How we write commit messages')
  await pane.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  const [update] = await sent(page, 'library_update')
  expect(update).toMatchObject({ item_id: 'r1', patch: { kind: 'rule', name: 'commit-style', description: 'How we write commit messages' } })
  expect(String((update.patch as Record<string, unknown>).content)).toContain('description: How we write commit messages')

  await pane.getByTestId('rules-import-input').setInputFiles({
    name: 'team-rule.md',
    mimeType: 'text/markdown',
    buffer: Buffer.from('---\nname: team-rule\ndescription: Team\n---\n\nBe kind.\n'),
  })
  await expect(page.getByText('Imported', { exact: true })).toBeVisible()
  const [imp] = await sent(page, 'library_import')
  expect(imp).toMatchObject({ file_name: 'team-rule.md', patch: { kind: 'rule' } })
  expect(imp.content).toContain('name: team-rule')
  expect(imp.client_msg_id).toBeTruthy()
})
