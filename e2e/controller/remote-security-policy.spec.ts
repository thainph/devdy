// What a browser may no longer change on the Host (security review of the
// Remote Control Host actions): the safety defaults in AI & Models are
// desktop-only to loosen, and radar fetch failures arrive as codes. Uses the
// `shellradar` fixture as is (frames are pushed from the test); 1440×900, no
// screenshots.
import { readFileSync } from 'node:fs'
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const FIXTURE = JSON.parse(readFileSync(new URL('./fixtures/shellradar.json', import.meta.url), 'utf8')) as {
  replies: Record<string, Record<string, unknown>[]>
}

type Fake = { sent: { action: string; [k: string]: unknown }[]; emit: (f: unknown) => void }

async function sent(page: Page, action: string) {
  return page.evaluate(
    (a) => (window as unknown as { __controllerFake: Fake }).__controllerFake.sent.filter((c) => c.action === a),
    action,
  )
}

async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: Fake }).__controllerFake.emit(f), frame)
}

async function open(page: Page, hash: string): Promise<void> {
  await prepare(page, { token: true })
  await page.goto(`/controller.html?fixture=shellradar&layout=desktop#${hash}`)
}

const hostSettings = FIXTURE.replies.app_settings_get[0] as { kind: string; settings: Record<string, string> }

test.use({ viewport: { width: 1440, height: 900 } })

test.describe('AI & Models: the safety defaults', () => {
  async function aiCard(page: Page) {
    await open(page, '/settings')
    await page.locator('[data-settings-section="ai"]').click()
    const card = page.locator('[data-settings-card="ai"]')
    await expect(card).toBeVisible()
    return card
  }

  test('bypassing permissions is not offered, and says where it is', async ({ page }) => {
    const card = await aiCard(page)
    await card.locator('[data-setting="default_permission_mode"]').click()
    await expect(page.getByRole('option').first()).toBeVisible()
    expect(await page.getByRole('option').count()).toBe(4)
    await expect(page.getByRole('option', { name: /bypass/i })).toHaveCount(0)
    await page.keyboard.press('Escape')
    await expect(card.locator('[data-bypass-desktop-only]')).toHaveText(
      'Bypass permissions can only be chosen in the Devdy desktop app.',
    )
  })

  test('a desktop-set bypass is shown as it is', async ({ page }) => {
    const card = await aiCard(page)
    await emit(page, { ...hostSettings, settings: { ...hostSettings.settings, default_permission_mode: 'bypassPermissions' } })
    await expect(card.getByText(/bypass/i).first()).toBeVisible()
  })

  test('strict MCP config can be turned on here, but only off on the desktop', async ({ page }) => {
    const card = await aiCard(page)
    const strict = card.locator('[data-setting="mcp_strict_config"]')
    await expect(strict).toBeEnabled()
    await expect(card.locator('[data-strict-desktop-only]')).toHaveCount(0)
    await strict.click()
    await expect.poll(async () => (await sent(page, 'app_settings_set')).at(-1)?.settings).toEqual({ mcp_strict_config: 'true' })

    // The Host now has it on: the switch locks, with the reason.
    await emit(page, { ...hostSettings, settings: { ...hostSettings.settings, mcp_strict_config: 'true' } })
    await expect(strict).toBeDisabled()
    await expect(card.locator('[data-strict-desktop-only]')).toHaveText(
      'Turning this off is only possible in the Devdy desktop app.',
    )
  })
})

test('Delivery Radar: a refresh failure code reads as a sentence', async ({ page }) => {
  await open(page, '/radar')
  const radar = FIXTURE.replies.radar_refresh[0] as Record<string, unknown>
  await expect(page.locator('[data-pane="left"]')).toContainText('Delivery Radar')
  await emit(page, { ...radar, errors: { 'proj-demo': 'rate_limited' } })
  // Several warnings fold into one line: open it.
  await page.locator('[data-radar-warnings]').click()
  const banner = page.locator('[data-radar-banner="proj-demo:err"]')
  await expect(banner).toContainText("GitHub's rate limit was hit; try again in a few minutes.")
  // An older Host still sends the text itself.
  await emit(page, { ...radar, errors: { 'proj-demo': 'boom from an old host' } })
  await expect(banner).toContainText('boom from an old host')
})

test.describe('composer: the upload limit', () => {
  const RUN = '/controller.html?fixture=session&layout=desktop#/p/proj-demo/run/run-alpha'

  async function openRun(page: Page) {
    await prepare(page, { token: true })
    await page.goto(RUN)
    const run = page.locator('[data-pane-key="run"]').first()
    await expect(run.getByText('I found the problem').first()).toBeVisible()
    return run
  }

  async function drop(page: Page, name: string, type: string, bytes: number): Promise<void> {
    await page.evaluate(
      ([n, t, size]) => {
        const dt = new DataTransfer()
        dt.items.add(new File([new Uint8Array(size as number)], n as string, { type: t as string }))
        const el = document.querySelector('[data-pane-key="run"] .run-composer textarea')!
        for (const e of ['dragenter', 'drop']) el.dispatchEvent(new DragEvent(e, { bubbles: true, cancelable: true, dataTransfer: dt }))
      },
      [name, type, bytes] as const,
    )
  }

  test('the attach button names the limits', async ({ page }) => {
    const run = await openRun(page)
    await expect(run.locator('.run-composer').getByRole('button', { name: 'Attach files (up to 10 MB per image, 8 MB per other file)' })).toBeVisible()
  })

  test('a file over 8 MB is refused before it is sent; an image keeps its 10 MB', async ({ page }) => {
    const run = await openRun(page)
    await drop(page, 'dump.zip', 'application/zip', 9 * 1024 * 1024)
    await expect(page.getByText('dump.zip is larger than 8 MB.')).toBeVisible()
    expect((await sent(page, 'run_upload_file')).length).toBe(0)
    await drop(page, 'shot.png', 'image/png', 9 * 1024 * 1024)
    await expect(run.locator('.run-composer img[src^="data:image/png"]')).toHaveCount(1)
  })
})
