// The web turns an MCP server ON only when it is http / sse to a public
// https:// URL (the Host refuses anything else as `desktop_only`); anything may
// be turned off. A server created from the web is saved off. Fixture: mcp.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const pane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="mcp"]')

async function sent(page: Page, action: string): Promise<Record<string, unknown>[]> {
  return page.evaluate(
    (a) =>
      (window as unknown as { __controllerFake: { sent: Record<string, unknown>[] } }).__controllerFake.sent.filter(
        (c) => c.action === a,
      ),
    action,
  )
}

async function open(page: Page, hash = '#/mcp'): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.goto(`/controller.html?fixture=mcp&layout=desktop${hash}`)
}

test('an off public https server can be switched on; a stdio one, once off, cannot', async ({ page }) => {
  await open(page)
  // docs: http to a public https:// URL, off → the switch works.
  await expect(pane(page).getByRole('switch', { name: 'Enable docs' })).toBeEnabled()

  // notion (stdio) may be turned off from the web…
  await pane(page).getByRole('switch', { name: 'Disable notion' }).click()
  expect(await sent(page, 'mcp_server_set_enabled')).toEqual([
    expect.objectContaining({ item_id: 'srv-notion', enabled: false }),
  ])
  // …but not back on: locked, with why.
  const locked = pane(page).getByRole('switch', { name: /^notion: Only the Devdy desktop app/ })
  await expect(locked).toBeDisabled()
})

test('a server created from the web says it was saved off', async ({ page }) => {
  await open(page)
  await pane(page).getByRole('button', { name: 'New' }).first().click()
  const detail = pane(page)
  await detail.locator('input[placeholder="my-mcp-server"]').fill('context7')
  await detail.locator('input[placeholder="https://example.com/mcp"]').fill('https://mcp.context7.com/mcp')
  await detail.getByRole('button', { name: 'Save', exact: true }).click()
  await expect(page.getByText('Saved turned off', { exact: false })).toBeVisible()
})
