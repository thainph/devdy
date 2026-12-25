// The MCP servers screen on a Host with `mcp_admin` (fixture mcp): the
// desktop's sidebar and detail panes over the Host's list. Secret values are
// write-only (key names and a "stored" badge only), what the Host executes is
// read-only (an existing server's command / args / URL, a new stdio server,
// Import / Export), and switches (in the pane and on each row), edits,
// deletes and Test connection go to the Host.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const pane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="mcp"]')
const sidebarRow = (page: Page, name: string) => pane(page).getByRole('listitem').filter({ hasText: name }).getByRole('button').first()

type Fake = { sent: Record<string, unknown>[]; refuse: Record<string, string> }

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

async function open(page: Page, hash = '#/mcp', extra = ''): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=mcp&layout=desktop${extra}${hash}`)
}

test('the sidebar has MCP on a Host that serves it, not on an older one', async ({ page }) => {
  await open(page, '#/dashboard')
  const row = page.locator('.app-sidebar a, .app-sidebar button', { hasText: 'MCP' }).first()
  await expect(row).toBeVisible()
  await row.click()
  await expect(pane(page)).toBeVisible()
  // The desktop's rows: one "My MCP" folder (built-ins, then servers), each
  // row with its transport chip; no folders by transport, no catalog.
  await expect(pane(page).getByText('My MCP', { exact: true })).toBeVisible()
  for (const g of ['stdio · local process', 'http · remote', 'sse · remote', 'Recommended servers']) {
    await expect(pane(page).getByText(g, { exact: true })).toHaveCount(0)
  }
  await expect(pane(page).getByRole('button', { name: /^Enabled notion stdio npx -y @notionhq\/notion-mcp-server --api-key \*\*\*/i })).toBeVisible()
  // sse on a Codex default engine is Claude-only, as on the desktop.
  await expect(pane(page).getByText('Claude only').first()).toBeVisible()

  await open(page, '#/dashboard', '&dropFeatures=mcp_admin')
  await expect(page.locator('.app-sidebar a, .app-sidebar button', { hasText: 'Projects' }).first()).toBeVisible()
  await expect(page.locator('.app-sidebar a, .app-sidebar button', { hasText: 'MCP' })).toHaveCount(0)
})

test('a stdio server: target read-only, values write-only, the edit sends no target', async ({ page }) => {
  await open(page, '#/mcp?id=srv-notion')
  const detail = pane(page)
  await expect(detail.getByText('notion', { exact: true }).first()).toBeVisible()

  // What the Host runs is locked, with why; the masked argument stays masked.
  await expect(detail.getByTestId('mcp-target-locked')).toContainText('only be changed in the Devdy desktop app')
  await expect(detail.getByTestId('mcp-target-locked')).toContainText('Credentials in the URL or arguments are hidden.')
  const command = detail.locator('input[placeholder="npx"]')
  await expect(command).toBeDisabled()
  await expect(detail.locator('textarea')).toHaveValue('-y\n@notionhq/notion-mcp-server\n--api-key\n***')

  // Keys only: a "stored" badge where the Host has a value, empty password fields.
  const keys = detail.locator('input[placeholder="KEY"]')
  await expect(keys).toHaveCount(2)
  await expect(detail.getByText('stored', { exact: true })).toHaveCount(1)
  const values = detail.locator('input[type="password"]')
  await expect(values.nth(0)).toHaveValue('')
  await expect(values.nth(1)).toHaveValue('')

  // Rename and rotate one value, then save.
  await detail.locator('input[placeholder="my-mcp-server"]').fill('notion-work')
  await values.nth(1).fill('ws-123')
  await detail.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  const [update] = await sent(page, 'mcp_server_update')
  expect(update.item_id).toBe('srv-notion')
  expect(update.mcp).toEqual({
    name: 'notion-work',
    description: 'Search & edit Notion pages',
    env: [{ key: 'NOTION_TOKEN' }, { key: 'NOTION_WORKSPACE', value: 'ws-123' }],
  })
  // Back to key-only rows: the typed value is gone from the page.
  await expect(values.nth(1)).toHaveValue('')
  await expect(detail.getByText('stored', { exact: true })).toHaveCount(2)

  // Export (a file with secrets) and Duplicate (a new process) stay on the desktop.
  await detail.getByRole('button', { name: 'More actions' }).click()
  await expect(page.getByRole('menuitem', { name: 'Export JSON (includes secrets)' })).toBeDisabled()
  await expect(page.getByRole('menuitem', { name: 'Duplicate' })).toBeDisabled()
})

test('switches: a server and a built-in, applied on the Host', async ({ page }) => {
  await open(page, '#/mcp?id=srv-notion')
  const detail = pane(page)
  await detail.getByRole('switch', { name: 'Disable', exact: true }).click()
  await expect(page.getByText('Disabled', { exact: true }).first()).toBeVisible()
  expect(await sent(page, 'mcp_server_set_enabled')).toEqual([
    expect.objectContaining({ item_id: 'srv-notion', enabled: false }),
  ])

  // Google: set up on the desktop (no account yet), switched here.
  await sidebarRow(page, 'google').click()
  await expect(pane(page).getByText('Built-in · no account').first()).toBeVisible()
  await expect(pane(page).getByRole('button', { name: 'Google settings' })).toHaveCount(0)
  await pane(page).getByRole('switch', { name: 'Disable', exact: true }).click()
  expect(await sent(page, 'mcp_builtin_set_enabled')).toEqual([
    expect.objectContaining({ item_id: 'google', enabled: false }),
  ])
})

test('a new server: http / sse only, saved with a client_msg_id, then selected', async ({ page }) => {
  await open(page)
  await expect(pane(page).getByText('My MCP', { exact: true })).toBeVisible()
  await pane(page).getByRole('button', { name: 'New' }).first().click()
  const detail = pane(page)
  await expect(detail.getByText('stdio servers run a process on the Host')).toBeVisible()
  // Test needs a saved server on the Host.
  await expect(detail.getByRole('button', { name: 'Test', exact: true })).toBeDisabled()

  await detail.locator('input[placeholder="my-mcp-server"]').fill('context7')
  await detail.locator('input[placeholder="https://example.com/mcp"]').fill('https://mcp.context7.com/mcp')
  await detail.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Saved', { exact: true })).toBeVisible()
  const [create] = await sent(page, 'mcp_server_create')
  expect(typeof create.client_msg_id).toBe('string')
  expect(create.mcp).toEqual({
    name: 'context7',
    description: '',
    transport: 'http',
    url: 'https://mcp.context7.com/mcp',
    headers: [],
    enabled: true,
  })
  await expect(page).toHaveURL(/#\/mcp\?id=srv-new$/)
})

test('each "My MCP" row has its own switch, always shown, applied on the Host', async ({ page }) => {
  await open(page)
  // Shown without hovering, on built-ins and servers alike.
  const devdy = pane(page).getByRole('switch', { name: /^(Enable|Disable) devdy$/ })
  await expect(devdy).toBeVisible()
  const notion = pane(page).getByRole('switch', { name: 'Disable notion' })
  await expect(notion).toBeVisible()
  await expect(notion).toHaveAttribute('aria-checked', 'true')

  // Switching a row does not select it.
  await notion.click()
  await expect(page.getByText('Disabled', { exact: true }).first()).toBeVisible()
  expect(await sent(page, 'mcp_server_set_enabled')).toEqual([
    expect.objectContaining({ item_id: 'srv-notion', enabled: false }),
  ])
  await expect(page).toHaveURL(/#\/mcp$/)

  await pane(page).getByRole('switch', { name: 'Disable google' }).click()
  expect(await sent(page, 'mcp_builtin_set_enabled')).toEqual([
    expect.objectContaining({ item_id: 'google', enabled: false }),
  ])
})

test('Test connection runs on the Host with only the typed values of stored keys', async ({ page }) => {
  await open(page, '#/mcp?id=srv-notion')
  const detail = pane(page)
  await detail.locator('input[type="password"]').nth(0).fill('typed-token')
  await detail.getByRole('button', { name: 'Test', exact: true }).click()
  await expect(detail.getByText('Server returned error: token *** rejected')).toBeVisible()
  expect((await sent(page, 'mcp_server_test'))[0]).toMatchObject({
    item_id: 'srv-notion',
    mcp: { env: [{ key: 'NOTION_TOKEN', value: 'typed-token' }] },
  })
})

test('refusals read like the desktop; delete asks first', async ({ page }) => {
  await open(page, '#/mcp?id=srv-docs')
  const detail = pane(page)
  await expect(detail.locator('input[placeholder="https://example.com/mcp"]')).toBeDisabled()
  await refuse(page, 'mcp_server_update', 'name_taken')
  await detail.locator('input[placeholder="my-mcp-server"]').fill('notion')
  await detail.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('An MCP server with that name already exists.')).toBeVisible()

  await detail.getByRole('button', { name: 'More actions' }).click()
  await page.getByRole('menuitem', { name: 'Delete' }).click()
  // Unsaved edits are covered by the delete confirm, as on the desktop.
  await page.getByRole('dialog').getByRole('button', { name: 'Delete' }).click()
  await expect(page.getByText('Deleted', { exact: true })).toBeVisible()
  expect(await sent(page, 'mcp_server_delete')).toEqual([expect.objectContaining({ item_id: 'srv-docs' })])
})
