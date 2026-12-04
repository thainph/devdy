// The desktop layout's Projects page: the desktop's card grid (search, footer
// chips from `project_list.links`, the hover toolbar the web keeps), opening a
// project's tab, Delivery Radar on one project, and the project settings that
// hold the per-project switches — at 1440 and 1920 wide.
import { expect, test, type Page } from '@playwright/test'
import { prepare, sentActions } from './helpers'

const leftPane = (page: Page) => page.locator('[data-pane="left"]')
const pane = (page: Page) => leftPane(page).locator('[data-pane-key="projects"]')
const card = (page: Page, name: string) => pane(page).locator('[data-project-row]', { hasText: name })

const PROJECTS = [
  {
    id: 'proj-demo',
    name: 'demo-app',
    path: '/work/demo-app',
    links: {
      github: { label: 'work', count: 2 },
      aws: { label: 'aws-dev', count: 1 },
      servers: [
        { id: 'v1', label: 'prod', role: 'production', status: 'online' },
        { id: 'v2', label: 'stage', role: 'staging', status: 'offline' },
        { id: 'v3', label: 'box', role: 'test' },
      ],
    },
  },
  { id: 'proj-site', name: 'website', path: '/work/website', links: { gitlab: { count: 1 } } },
  { id: 'proj-api', name: 'Đà Nẵng api', path: '/work/api', links: {} },
  // An older Host: no links at all.
  { id: 'proj-old', name: 'legacy', path: '/work/legacy' },
]

const TOGGLES = {
  kind: 'project_toggles',
  project_id: 'proj-demo',
  mcp_servers: [{ id: 'm1', name: 'pms', enabled: true }],
  skills: [
    { id: 's1', name: 'git-flow', enabled: true },
    { id: 's2', name: 'run', enabled: false },
  ],
  rules: [],
  builtin_devdy: { enabled: true, global: true },
  servers: [{ id: 'v1', name: 'prod', enabled: true }],
  github_accounts: [
    { id: 'gh-oss', name: 'oss', enabled: true },
    { id: 'gh-work', name: 'work', enabled: true, is_default: true },
  ],
  gitlab_accounts: [],
  aws_accounts: [],
  azure_accounts: [],
  claude_accounts: [{ id: 'c1', name: 'main', enabled: false, is_default: true }],
}

async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => {
    ;(window as unknown as { __controllerFake: { emit: (x: unknown) => void } }).__controllerFake.emit(f)
  }, frame)
}

async function sent(page: Page): Promise<Record<string, unknown>[]> {
  return page.evaluate(
    () => (window as unknown as { __controllerFake: { sent: Record<string, unknown>[] } }).__controllerFake.sent,
  )
}

async function open(page: Page, width = 1440): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width, height: 900 })
  await page.goto('/controller.html?fixture=default&layout=desktop#/projects')
  await expect(card(page, 'demo-app')).toBeVisible()
  await emit(page, { kind: 'project_list', projects: PROJECTS })
  await expect(card(page, 'legacy')).toBeVisible()
}

/** Distinct column positions of the cards. */
async function columns(page: Page): Promise<number> {
  const xs = await pane(page).locator('[data-project-row]').evaluateAll((els) => els.map((e) => Math.round(e.getBoundingClientRect().left)))
  return new Set(xs).size
}

for (const [width, cols] of [[1440, 2], [1920, 3]] as const) {
  test(`projects grid at ${width}px matches the desktop page`, async ({ page }, info) => {
    await open(page, width)
    // Header: title, count, search (no Add on the web).
    await expect(pane(page).getByRole('heading', { name: 'Projects' })).toBeVisible()
    await expect(pane(page).getByText('4', { exact: true })).toBeVisible()
    await expect(pane(page).getByPlaceholder('Search projects by name…')).toBeVisible()
    await expect(pane(page).getByRole('button', { name: 'Add Project' })).toHaveCount(0)
    expect(await columns(page)).toBe(cols)

    // Footer chips, in the desktop's order, from the Host's links.
    const demo = card(page, 'demo-app')
    await expect(demo).toContainText('/work/demo-app')
    const chips = demo.locator('.ui-badge-info, .ui-badge-success, .ui-badge-error, .ui-badge-neutral, .ui-badge-primary')
    await expect(chips).toHaveText(['work+1', 'prod', 'stage', '+1', 'aws-dev'])
    await expect(demo.locator('.ui-badge-success')).toHaveAttribute('title', 'production · online')
    await expect(demo.locator('.ui-badge-neutral')).toHaveAttribute('title', 'box')
    // A default git account without a label (gone on the Host).
    await expect(card(page, 'website').locator('.ui-badge-warning')).toHaveText('Unknown')
    await expect(card(page, 'legacy').locator('[class*="ui-badge-"]')).toHaveCount(0)

    // The hover toolbar keeps what the web can do: Radar and settings only.
    await demo.hover()
    await expect(demo.getByRole('button', { name: /^Delivery Radar/ })).toBeVisible()
    await expect(demo.getByRole('button', { name: 'Project settings' })).toBeVisible()
    for (const desktopOnly of ['Open project in VS Code', 'Open project folder', 'Open project folder in terminal', 'Remove project', 'Drag to reorder']) {
      await expect(demo.getByRole('button', { name: desktopOnly })).toHaveCount(0)
    }
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true)
    await info.attach(`projects-${width}`, { body: await page.screenshot(), contentType: 'image/png' })
  })
}

test('search filters by name (accents folded) and clears', async ({ page }) => {
  await open(page)
  const search = pane(page).getByPlaceholder('Search projects by name…')
  await search.fill('da nang')
  await expect(pane(page).locator('[data-project-row]')).toHaveCount(1)
  await expect(card(page, 'Đà Nẵng api')).toBeVisible()
  await expect(pane(page).getByText('1/4', { exact: true })).toBeVisible()
  await search.fill('zzz')
  await expect(pane(page).getByText('No projects match')).toBeVisible()
  await pane(page).getByRole('button', { name: 'Clear search' }).last().click()
  await expect(pane(page).locator('[data-project-row]')).toHaveCount(4)
})

test("a card opens the project's tab", async ({ page }) => {
  await open(page)
  await card(page, 'website').click()
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#/p/proj-site')
  await expect(page.locator('.app-titlebar [data-drag-index]', { hasText: 'website' })).toBeVisible()
})

test('Radar opens Delivery Radar on that project', async ({ page }) => {
  await open(page)
  await card(page, 'demo-app').hover()
  await card(page, 'demo-app').getByRole('button', { name: /^Delivery Radar/ }).click()
  await expect.poll(() => new URL(page.url()).hash).toContain('#/radar?project=proj-demo')
  await expect(page.locator('[data-pane-key="radar"]')).toBeVisible()
})

test('project settings hold the switches, in the desktop frame', async ({ page }, info) => {
  await open(page, 1440)
  // The list itself never fetches switches.
  expect(await sentActions(page)).not.toContain('project_toggles_get')
  await card(page, 'demo-app').hover()
  await card(page, 'demo-app').getByRole('button', { name: 'Project settings' }).click()

  const settings = pane(page).locator('[data-project-settings]')
  await expect(settings).toBeVisible()
  await expect(settings.getByRole('heading', { name: 'demo-app' })).toBeVisible()
  await expect(settings.getByText('/work/demo-app')).toBeVisible()
  await expect.poll(async () => (await sent(page)).filter((c) => c.action === 'project_toggles_get').map((c) => c.project_id)).toEqual(['proj-demo'])
  // Loading until the switches arrive.
  await expect(settings.locator('[data-loading]')).toBeVisible()
  await emit(page, TOGGLES)

  // Only the switch sections; Overview / Board / Tool permissions stay on the desktop.
  for (const s of ['Skills', 'Rules', 'MCP', 'Servers', 'GitHub', 'GitLab', 'AWS', 'Azure', 'Claude']) {
    await expect(settings.getByRole('button', { name: s, exact: true })).toBeVisible()
  }
  for (const s of ['Overview', 'GitHub Project', 'Tool Permissions']) {
    await expect(settings.getByRole('button', { name: s, exact: true })).toHaveCount(0)
  }
  const rows = settings.locator('[data-toggle-row]')
  await expect(rows).toHaveCount(2)
  await expect(rows.first()).toContainText('git-flow')
  await info.attach('project-settings-1440', { body: await page.screenshot(), contentType: 'image/png' })

  // Flip `run` on → project_toggle_set for that skill.
  await rows.filter({ hasText: 'run' }).getByRole('switch').click()
  await expect
    .poll(async () => (await sent(page)).filter((c) => c.action === 'project_toggle_set').at(-1))
    .toMatchObject({ project_id: 'proj-demo', toggle_kind: 'skill', item_id: 's2', enabled: true })
  await expect(rows.filter({ hasText: 'run' }).getByRole('switch')).toHaveAttribute('aria-checked', 'true')

  // GitHub: the project's default account (the row the Host marks) is marked.
  await settings.getByRole('button', { name: 'GitHub', exact: true }).click()
  await expect(settings.getByRole('button', { name: 'GitHub', exact: true })).toHaveAttribute('aria-current', 'page')
  await expect(settings.getByRole('button', { name: 'Skills', exact: true })).not.toHaveAttribute('aria-current', 'page')
  await expect(rows.filter({ hasText: 'work' })).toContainText('Default')
  await expect(rows.filter({ hasText: 'oss' })).not.toContainText('Default')

  // MCP: the built-in server heads the list.
  await settings.getByRole('button', { name: 'MCP', exact: true }).click()
  await expect(settings.getByText('devdy', { exact: true })).toBeVisible()
  await expect(settings.getByText('Applies to every project')).toBeVisible()

  // Claude: none linked → which default applies.
  await settings.getByRole('button', { name: 'Claude', exact: true }).click()
  await expect(settings.getByText('Using the default account (main).')).toBeVisible()

  // Rules: empty → added on the desktop.
  await settings.getByRole('button', { name: 'Rules', exact: true }).click()
  await expect(settings.getByText('Add one in the Devdy desktop app.')).toBeVisible()

  // Back to the grid.
  await settings.getByRole('button', { name: 'Projects' }).click()
  await expect(card(page, 'demo-app')).toBeVisible()
})
