// Project administration on a Host with `project_admin` (fixture
// projects-admin): Add Project (a typed folder, then the desktop's dialog),
// Remove with a confirm, the sidebar's conflict badge, and the project
// settings the desktop has beyond the switches — Overview (rename,
// repositories, worktrees), GitHub board, groups, warnings, conflicts and
// tool permissions.
import { readFileSync } from 'node:fs'
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const FIXTURE = JSON.parse(readFileSync(new URL('./fixtures/projects-admin.json', import.meta.url), 'utf8')) as {
  replies: Record<string, Record<string, unknown>[]>
}

const leftPane = (page: Page) => page.locator('[data-pane="left"]')
const pane = (page: Page) => leftPane(page).locator('[data-pane-key="projects"]')
const card = (page: Page, name: string) => pane(page).locator('[data-project-row]', { hasText: name })
const settings = (page: Page) => pane(page).locator('[data-project-settings]')
const dialog = (page: Page) => page.locator('.ui-modal')

type Fake = {
  sent: Record<string, unknown>[]
  emit: (f: unknown) => void
  refuse: Record<string, string>
}

async function sent(page: Page, action: string): Promise<Record<string, unknown>[]> {
  return page.evaluate(
    (a) => (window as unknown as { __controllerFake: Fake }).__controllerFake.sent.filter((c) => c.action === a),
    action,
  )
}

async function refuse(page: Page, action: string, reason: string): Promise<void> {
  await page.evaluate(
    ([a, r]) => {
      ;(window as unknown as { __controllerFake: Fake }).__controllerFake.refuse[a] = r
    },
    [action, reason] as const,
  )
}

async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: Fake }).__controllerFake.emit(f), frame)
}

async function open(page: Page, fixture = 'projects-admin'): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=${fixture}&layout=desktop#/projects`)
  await expect(card(page, 'demo-app')).toBeVisible()
}

async function openSettings(page: Page): Promise<void> {
  await card(page, 'demo-app').hover()
  await card(page, 'demo-app').getByRole('button', { name: 'Project settings' }).click()
  await expect(settings(page)).toBeVisible()
}

test('the sidebar badges skill / rule conflicts in the warning tone', async ({ page }) => {
  await open(page)
  const row = page.locator('.app-sidebar a, .app-sidebar button', { hasText: 'Projects' }).first()
  const badge = row.locator('[class*="warning"]', { hasText: '3' })
  await expect(badge).toBeVisible()
})

test('Add Project: a typed folder, the desktop dialog, then the new project', async ({ page }, info) => {
  await open(page)
  await pane(page).getByRole('button', { name: 'Add Project' }).click()

  // Step 1: the folder (no picker on the Host's machine); the Host refuses one outside home.
  const path = dialog(page).getByLabel('Path')
  await expect(path).toBeFocused()
  await refuse(page, 'project_detect', 'path_refused')
  await path.fill('/etc')
  await dialog(page).getByRole('button', { name: 'Continue' }).click()
  await expect(dialog(page).getByRole('alert')).toHaveText(
    "That folder can't be added from here. It must be inside the Host user's home folder, not a hidden folder or ~/Library, and be a git repository or hold one in a direct subfolder. Add other folders in the Devdy desktop app.",
  )
  await page.evaluate(() => {
    delete (window as unknown as { __controllerFake: Fake }).__controllerFake.refuse.project_detect
  })
  await path.fill('~/work/new-app')
  await path.press('Enter')
  await expect.poll(async () => (await sent(page, 'project_detect')).at(-1)?.path).toBe('~/work/new-app')

  // Step 2: the desktop's dialog with what the Host found.
  await expect(dialog(page).getByText('/home/dev/work/new-app', { exact: true })).toBeVisible()
  await expect(dialog(page).getByPlaceholder('My Project')).toHaveValue('new-app')
  await expect(dialog(page).getByText('2 auto-detected')).toBeVisible()
  const rows = dialog(page).locator('[data-add-repo-row]')
  await expect(rows).toHaveCount(2)
  await info.attach('add-project-dialog', { body: await page.screenshot(), contentType: 'image/png' })

  // Add one from a URL, drop a detected one.
  await dialog(page).getByPlaceholder(/github\.com/).fill('https://github.com/acme/api')
  await dialog(page).getByRole('button', { name: 'Add', exact: true }).click()
  await expect(rows).toHaveCount(3)
  await rows.filter({ hasText: 'docs' }).getByRole('button', { name: 'Remove repository' }).click()
  await expect(rows).toHaveCount(2)
  await dialog(page).getByPlaceholder('My Project').fill('New App')

  await dialog(page).getByRole('button', { name: 'Add Project' }).click()
  await expect.poll(async () => (await sent(page, 'project_add')).length).toBe(1)
  const add = (await sent(page, 'project_add'))[0]
  expect(add.path).toBe('/home/dev/work/new-app')
  expect(typeof add.client_msg_id).toBe('string')
  expect(add.patch).toEqual({
    name: 'New App',
    repos: [
      { name: 'new-app', path: '/home/dev/work/new-app', provider: 'github', github_owner: 'acme', github_repo: 'new-app', gitlab_project_path: null },
      { name: 'api', path: '/home/dev/work/new-app', provider: 'github', github_owner: 'acme', github_repo: 'api', gitlab_project_path: null },
    ],
  })
  // Added: the toast, and the new project's tab.
  await expect(page.getByText('Project added')).toBeVisible()
  await expect.poll(() => new URL(page.url()).hash).toBe('#/p/proj-new')
})

test('the empty state offers Add Project', async ({ page }) => {
  await open(page)
  await emit(page, { kind: 'project_list', projects: [] })
  await pane(page).getByRole('button', { name: 'Add Project' }).last().click()
  await expect(dialog(page).getByLabel('Path')).toBeVisible()
})

test('Remove asks first, then removes the project', async ({ page }) => {
  await open(page)
  await card(page, 'website').hover()
  await card(page, 'website').getByRole('button', { name: 'Remove project' }).click()
  await expect(dialog(page)).toContainText('Remove project "website"? (Files are NOT deleted)')
  await dialog(page).getByRole('button', { name: 'Cancel' }).click()
  expect(await sent(page, 'project_remove')).toHaveLength(0)

  await card(page, 'website').hover()
  await card(page, 'website').getByRole('button', { name: 'Remove project' }).click()
  await dialog(page).getByRole('button', { name: 'Remove' }).click()
  await expect.poll(async () => (await sent(page, 'project_remove')).map((c) => c.project_id)).toEqual(['proj-site'])
  await expect(page.getByText('Deleted')).toBeVisible()
})

test('project settings: Overview renames, adds / removes repos and edits worktrees', async ({ page }, info) => {
  await open(page)
  await openSettings(page)
  const s = settings(page)
  // Overview first, as on the desktop; every desktop section is there.
  for (const name of ['Overview', 'Skills', 'GitHub Project', 'Tool Permissions', 'Conflicts']) {
    await expect(s.getByRole('button', { name, exact: true })).toBeVisible()
  }
  await expect(s.getByRole('button', { name: 'Overview', exact: true })).toHaveAttribute('aria-current', 'page')
  const overview = s.locator('[data-section="overview"]')
  await expect(overview.locator('[data-repo-row]')).toHaveCount(1)
  await expect(overview.getByRole('link', { name: 'demo-app' })).toHaveAttribute('href', 'https://github.com/acme/demo-app')
  await expect(overview.getByText('devdy/fx')).toBeVisible()
  // No desktop-only "Manage" links on the web.
  await expect(s.getByRole('link', { name: 'Manage' })).toHaveCount(0)
  await info.attach('project-settings-overview', { body: await page.screenshot(), contentType: 'image/png' })

  // Rename (auto-saved).
  await overview.getByLabel('Project name').fill('demo')
  await expect.poll(async () => (await sent(page, 'project_rename')).at(-1)).toMatchObject({ project_id: 'proj-demo', text: 'demo' })

  // A repo from a URL; the one already there is flagged.
  const url = overview.getByPlaceholder(/github\.com/)
  await url.fill('https://github.com/acme/demo-app')
  await expect(overview.getByText('Already added')).toBeVisible()
  await url.fill('https://gitlab.com/acme/infra')
  await overview.getByRole('button', { name: 'Add', exact: true }).click()
  await expect.poll(async () => (await sent(page, 'project_repo_add')).at(-1)?.patch).toEqual({
    name: 'infra', provider: 'gitlab', github_owner: null, github_repo: null, gitlab_project_path: 'acme/infra',
  })

  // Remove a repo, behind the desktop's confirm.
  await overview.locator('[data-repo-row]').getByRole('button', { name: 'Remove repository' }).click()
  await dialog(page).getByRole('button', { name: 'Remove' }).click()
  await expect.poll(async () => (await sent(page, 'project_repo_remove')).at(-1)).toMatchObject({ item_id: 'r1' })

  // Worktrees: the base branch is saved on blur when changed; the setup
  // command is read-only (desktop-only); removing one asks first.
  const setup = overview.getByPlaceholder('pnpm install')
  await expect(setup).toHaveAttribute('readonly', '')
  await expect(overview.locator('[data-setup-cmd-note]')).toHaveText(
    'The setup command runs on the Host for every new worktree, so it can only be changed in the Devdy desktop app.',
  )
  const base = overview.getByPlaceholder(/^Default:/)
  await base.fill('develop')
  await base.blur()
  await expect.poll(async () => (await sent(page, 'project_worktree_set')).at(-1)?.patch).toEqual({ base_branch: 'develop', setup_cmd: null })
  await overview.getByRole('button', { name: 'Delete worktree' }).click()
  await dialog(page).getByRole('button', { name: 'Delete' }).click()
  await expect.poll(async () => (await sent(page, 'project_worktree_remove')).at(-1)).toMatchObject({ item_id: 'wt1' })
})

test('project settings: board, groups, warnings, conflicts and tool permissions', async ({ page }) => {
  await open(page)
  await openSettings(page)
  const s = settings(page)

  // The conflict banner leads to the Conflicts section.
  await expect(s.locator('[data-conflict-banner]')).toBeVisible()
  await s.locator('[data-conflict-banner]').getByRole('button', { name: 'Resolve' }).click()
  const conflicts = s.locator('[data-conflict-row]')
  await expect(conflicts).toHaveCount(2)
  await conflicts.filter({ hasText: 'language' }).getByRole('button', { name: 'Keep local' }).click()
  await expect.poll(async () => (await sent(page, 'project_conflict_resolve')).at(-1)).toMatchObject({
    item_id: 'k2', patch: { kind: 'rule', overwrite: false },
  })

  // GitHub board: one at a time, under its account.
  await s.getByRole('button', { name: 'GitHub Project', exact: true }).click()
  const boards = s.locator('[data-board-row]')
  await expect(boards).toHaveCount(2)
  await expect(s.getByText('work · @octo')).toBeVisible()
  await expect(boards.filter({ hasText: 'Roadmap' }).getByRole('switch')).toHaveAttribute('aria-checked', 'true')
  await boards.filter({ hasText: 'Bugs' }).getByRole('switch').click()
  await expect.poll(async () => (await sent(page, 'project_board_set')).at(-1)).toMatchObject({ item_id: 'b2' })
  await boards.filter({ hasText: 'Roadmap' }).getByRole('switch').click()
  await expect.poll(async () => (await sent(page, 'project_board_set')).at(-1)).not.toHaveProperty('item_id')

  // Skills: group switches (re-apply a partly applied one) and the instruction warnings.
  await s.getByRole('button', { name: 'Skills', exact: true }).click()
  const groups = s.locator('[data-group-toggles]')
  await expect(groups).toContainText('frontend')
  await expect(s.locator('[data-instruction-warnings]')).toBeVisible()
  await groups.getByRole('button', { name: 'Re-apply the full group' }).click()
  await expect.poll(async () => (await sent(page, 'project_group_set')).at(-1)).toMatchObject({
    item_id: 'g2', enabled: true, patch: { kind: 'skill' },
  })
  await groups.getByRole('switch').first().click()
  await expect.poll(async () => (await sent(page, 'project_group_set')).at(-1)).toMatchObject({ item_id: 'g1', enabled: false })

  // Tool permissions: deny, revoke, reset all (behind a confirm); allowing a
  // tool is desktop-only, so no "→ Allow" is offered.
  await s.getByRole('button', { name: 'Tool Permissions', exact: true }).click()
  const tools = s.locator('[data-tool-row]')
  await expect(tools).toHaveCount(3)
  await expect(tools.filter({ hasText: 'WebFetch' }).getByRole('button', { name: /allow/i })).toHaveCount(0)
  await expect(s.locator('[data-allow-desktop-only]')).toBeVisible()
  await tools.filter({ hasText: 'Bash' }).getByRole('button', { name: /deny/i }).click()
  await expect.poll(async () => (await sent(page, 'project_tool_perm_set')).at(-1)?.patch).toEqual({ op: 'deny', tool: 'Bash' })
  await tools.filter({ hasText: 'Bash' }).getByRole('button', { name: 'Revoke' }).click()
  await expect.poll(async () => (await sent(page, 'project_tool_perm_set')).at(-1)?.patch).toEqual({ op: 'reset', tool: 'Bash' })
  await s.getByRole('button', { name: 'Reset all' }).click()
  await dialog(page).getByRole('button', { name: 'Reset all' }).click()
  await expect.poll(async () => (await sent(page, 'project_tool_perm_set')).at(-1)?.patch).toEqual({ op: 'reset_all' })

  // The Host answers a write with the fresh settings: resolved conflicts go.
  await emit(page, { ...FIXTURE.replies.project_settings_get[0], conflicts: [] })
  await expect(s.getByRole('button', { name: 'Conflicts', exact: true })).toHaveCount(0)
  await expect(s.locator('[data-conflict-banner]')).toHaveCount(0)
})

test('an older Host keeps the view-only page', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto('/controller.html?fixture=projects-admin&layout=desktop&dropFeatures=project_admin#/projects')
  await expect(card(page, 'demo-app')).toBeVisible()
  await expect(pane(page).getByRole('button', { name: 'Add Project' })).toHaveCount(0)
  await card(page, 'demo-app').hover()
  await expect(card(page, 'demo-app').getByRole('button', { name: 'Remove project' })).toHaveCount(0)
  await card(page, 'demo-app').getByRole('button', { name: 'Project settings' }).click()
  await expect(settings(page).getByRole('button', { name: 'Overview', exact: true })).toHaveCount(0)
  expect(await sent(page, 'project_settings_get')).toHaveLength(0)
})
