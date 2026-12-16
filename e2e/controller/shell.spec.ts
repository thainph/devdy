// The desktop layout's shell (remote-desktop plan D1, D3, D8, D9): title bar,
// sidebar, project tabs, split view, keyboard, palette, and the Projects /
// Settings / About panes — at 1024, 1440 and 1920 wide.
import { expect, test, type Page } from '@playwright/test'
import { prepare, sentActions } from './helpers'

const WIDTHS = [1024, 1440, 1920] as const

const shell = (page: Page) => page.locator('.ctl-desktop-shell')
const sidebar = (page: Page) => page.locator('.app-sidebar')
const tabStrip = (page: Page) => page.locator('.app-titlebar')
const tab = (page: Page, name: string) => tabStrip(page).locator('[data-drag-index]', { hasText: name })
const leftPane = (page: Page) => page.locator('[data-pane="left"]')
const rightPane = (page: Page) => page.locator('[data-pane="right"]')

async function open(page: Page, hash = '', width = 1440): Promise<void> {
  await prepare(page, { token: true })
  await page.setViewportSize({ width, height: 900 })
  await page.goto(`/controller.html?fixture=default&layout=desktop${hash}`)
  await expect(shell(page)).toBeVisible()
}

/** The modifier the shell treats as ⌘ (C/desktop/keymap.ts `isMacPlatform`;
 * the emulated device decides). */
async function mod(page: Page): Promise<'Meta' | 'Control'> {
  const mac = await page.evaluate(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
    return /mac|iphone|ipad|ipod/i.test(nav.userAgentData?.platform || navigator.platform || navigator.userAgent)
  })
  return mac ? 'Meta' : 'Control'
}

for (const width of WIDTHS) {
  test(`chrome at ${width}px: title bar, tabs, the web's sidebar rows`, async ({ page }, info) => {
    await open(page, '#/projects', width)
    await expect(tabStrip(page).getByText('Devdy', { exact: true })).toBeVisible()
    await expect(tab(page, 'Projects')).toBeVisible()
    // The pending pill counts the fixture's one waiting prompt.
    await expect(tabStrip(page).getByRole('button', { name: /waiting/i })).toContainText('1')

    for (const row of ['Dashboard', 'Projects', 'PR Reviews', 'GitHub Mentions', 'Delivery Radar', 'Todos', 'Notes', 'Slack & Discord', 'Processes', 'Settings', 'About']) {
      await expect(sidebar(page).getByTitle(row, { exact: true })).toBeVisible()
    }
    for (const hidden of ['Calendar', 'Secret notes', 'Skills', 'Rules', 'MCP', 'Servers', 'Stats']) {
      await expect(sidebar(page).getByTitle(hidden, { exact: true })).toHaveCount(0)
    }
    // Projects is lit; PR badge from the fixture's PRs waiting for review.
    await expect(sidebar(page).locator('.is-active')).toHaveAttribute('title', 'Projects')
    await expect(sidebar(page).getByTitle('PR Reviews', { exact: true }).locator('.nav-badge')).toBeVisible()
    // The Projects pane lists the Host's projects (its switches: projects.spec.ts).
    await expect(leftPane(page).locator('[data-pane-key="projects"]')).toBeVisible()
    await expect(leftPane(page).locator('[data-project-row]', { hasText: 'demo-app' })).toBeVisible()
    // No horizontal page scroll, whatever the width.
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true)
    await info.attach(`shell-${width}`, { body: await page.screenshot(), contentType: 'image/png' })
  })
}

test('sidebar rows open their screens as tabs; tabs are kept per browser', async ({ page }) => {
  await open(page, '#/dashboard')
  await sidebar(page).getByTitle('Settings', { exact: true }).click()
  await expect(leftPane(page).locator('[data-pane-key="settings"]')).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#/settings')
  await sidebar(page).getByTitle('PR Reviews', { exact: true }).click()
  expect(new URL(page.url()).hash).toBe('#/pr-inbox')
  await expect(tab(page, 'Settings')).toBeVisible()
  await expect(tab(page, 'PR Reviews')).toBeVisible()

  await page.reload()
  await expect(shell(page)).toBeVisible()
  await expect(tab(page, 'Settings')).toBeVisible()
  await expect(tab(page, 'PR Reviews')).toBeVisible()
})

test('⌥ shortcuts switch and close tabs; ⌘ keys stay the browser’s', async ({ page }) => {
  await open(page, '#/dashboard')
  await sidebar(page).getByTitle('Settings', { exact: true }).click()
  await sidebar(page).getByTitle('About', { exact: true }).click()
  expect(new URL(page.url()).hash).toBe('#/about')

  await page.keyboard.press('Alt+Digit1')
  await expect.poll(() => new URL(page.url()).hash).toBe('#/dashboard')
  await page.keyboard.press('Alt+Digit9')
  await expect.poll(() => new URL(page.url()).hash).toBe('#/about')
  await page.keyboard.press('Alt+Shift+BracketLeft')
  await expect.poll(() => new URL(page.url()).hash).toBe('#/settings')
  await page.keyboard.press('Alt+Shift+KeyW')
  await expect(tab(page, 'Settings')).toHaveCount(0)

  // ⌘1 is the browser's: the page leaves it alone.
  const m = await mod(page)
  const before = new URL(page.url()).hash
  await page.keyboard.press(`${m}+Digit1`)
  expect(new URL(page.url()).hash).toBe(before)
})

test('⌘\\ splits: session left, screen right, compact sidebar, resizable divider', async ({ page }) => {
  await open(page, '#/p/proj-demo/run/run-alpha')
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  const m = await mod(page)

  await page.keyboard.press(`${m}+Backslash`)
  await expect(page.locator('.split-host.is-split')).toBeVisible()
  await expect(rightPane(page)).toContainText('Pick a screen')
  // The sidebar shrinks to its icons.
  await expect(sidebar(page)).toHaveClass(/is-compact/)

  // A sidebar screen lands in the right half; the session stays left.
  await sidebar(page).getByTitle('Settings', { exact: true }).click()
  await expect(rightPane(page).locator('[data-pane-key="settings"]')).toBeVisible()
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#/p/proj-demo/run/run-alpha')
  await expect(rightPane(page)).toHaveClass(/is-focused/)

  // A click in the left half moves the focus there.
  await leftPane(page).click({ position: { x: 40, y: 200 } })
  await expect(leftPane(page)).toHaveClass(/is-focused/)

  // Divider: keys move it; both halves keep their minimum width.
  const divider = page.getByRole('separator')
  const start = Number(await divider.getAttribute('aria-valuenow'))
  await divider.focus()
  await page.keyboard.press('ArrowRight')
  await expect.poll(async () => Number(await divider.getAttribute('aria-valuenow'))).toBeGreaterThan(start)
  await page.keyboard.press('End')
  const right = await rightPane(page).boundingBox()
  expect(right!.width).toBeGreaterThanOrEqual(319)
  await page.keyboard.press('Home')
  const left = await leftPane(page).boundingBox()
  expect(left!.width).toBeGreaterThanOrEqual(359)

  // Off again: the focused (left) half shows full width; the split is kept per browser.
  await page.keyboard.press(`${m}+Backslash`)
  await expect(page.locator('.split-host.is-split')).toHaveCount(0)
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
})

test('"Open in right half" from a tab menu', async ({ page }) => {
  await open(page, '#/p/proj-demo/run/run-alpha')
  await sidebar(page).getByTitle('Slack & Discord', { exact: true }).click()
  await tab(page, 'Slack & Discord').click({ button: 'right' })
  // The web's tab menu has no pop-out, Finder or project-path items.
  await expect(page.getByRole('menuitem', { name: /pop out|own window/i })).toHaveCount(0)
  await page.getByRole('menuitem', { name: /right half/i }).click()
  await expect(page.locator('.split-host.is-split')).toBeVisible()
  await expect(rightPane(page).locator('[data-pane-key="slack"]')).toBeVisible()
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
})

test('⌘K palette finds a session and opens it in its project tab', async ({ page }) => {
  await open(page, '#/dashboard')
  const m = await mod(page)
  await page.keyboard.press(`${m}+KeyK`)
  const input = page.getByRole('combobox')
  await expect(input).toBeFocused()
  await input.fill('paginat')
  await expect(page.getByRole('option').first()).toContainText('Add pagination to the orders API')
  await page.keyboard.press('Enter')
  await expect.poll(() => new URL(page.url()).hash).toBe('#/p/proj-demo/run/run-beta')
  await expect(tab(page, 'demo-app')).toBeVisible()
})

test('⌘/ opens the shortcuts with the web column', async ({ page }) => {
  await open(page, '#/dashboard')
  await page.keyboard.press(`${await mod(page)}+Slash`)
  const about = leftPane(page).locator('[data-pane-key="about"]')
  await expect(about).toBeVisible()
  await expect(about.locator('[data-shortcut="gotoTab"] td').nth(2)).toHaveText(/⌥1…8|Alt\+1…8/)
  await expect(about.locator('[data-shortcut="palette"] td').nth(2)).toHaveText(/same/)
  await expect(about.locator('[data-shortcut="closeWindow"] td').nth(2)).toHaveText('—')
})

test('⌃⌘S hides the sidebar, ⌘. is Focus mode (Esc leaves it)', async ({ page }) => {
  await open(page, '#/dashboard')
  const m = await mod(page)
  await page.keyboard.press(m === 'Meta' ? 'Control+Meta+KeyS' : 'Control+Alt+KeyS')
  await expect(sidebar(page)).toHaveCount(0)
  await page.keyboard.press(m === 'Meta' ? 'Control+Meta+KeyS' : 'Control+Alt+KeyS')
  await expect(sidebar(page)).toBeVisible()

  await page.keyboard.press(`${m}+Period`)
  await expect(tabStrip(page)).toHaveCount(0)
  await expect(sidebar(page)).toHaveCount(0)
  await page.keyboard.press('Escape')
  await expect(tabStrip(page)).toBeVisible()
})

test('the pending pill brings the front card forward, as on the desktop (no navigation)', async ({ page }) => {
  await open(page, '#/dashboard')
  await tabStrip(page).getByRole('button', { name: /waiting/i }).click()
  // The prompt is answered in its card: the keyboard goes there, the screen stays.
  await expect.poll(() => page.evaluate(() => !!document.activeElement?.closest('[role="dialog"]'))).toBe(true)
  expect(new URL(page.url()).hash).toBe('#/dashboard')
})

test('a reconnect re-pulls what the shell shows', async ({ page }) => {
  await open(page, '#/projects')
  await expect(leftPane(page).locator('[data-project-row]', { hasText: 'demo-app' })).toBeVisible()
  const count = async (action: string) => (await sentActions(page)).filter((a) => a === action).length
  const runs = await count('list_runs')
  const projects = await count('list_projects')
  const pending = await count('list_pending')
  await page.evaluate(() => (window as unknown as { __controllerFake: { reconnect: () => void } }).__controllerFake.reconnect())
  await expect.poll(() => count('list_runs')).toBeGreaterThan(runs)
  await expect.poll(() => count('list_projects')).toBeGreaterThan(projects)
  await expect.poll(() => count('list_pending')).toBeGreaterThan(pending)
  await expect(page.locator('[data-connection-dot] .bg-success')).toBeVisible()
})

/** Deliver a Host frame through the fake connection. */
async function emitFrame(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => {
    ;(window as unknown as { __controllerFake: { emit: (x: unknown) => void } }).__controllerFake.emit(f)
  }, frame)
}

test('⌥ keys type in a text field and wait behind a dialog; ⌘K still works there', async ({ page }) => {
  await open(page, '#/dashboard')
  await sidebar(page).getByTitle('Settings', { exact: true }).click()
  await sidebar(page).getByTitle('About', { exact: true }).click()
  const tabsBefore = await tabStrip(page).locator('[data-drag-index]').count()
  // A field of some screen: every ⌥ remap goes to it, none acts on the shell.
  await page.evaluate(() => {
    const ta = document.createElement('textarea')
    ta.id = 'probe'
    document.querySelector('[data-pane="left"]')!.prepend(ta)
    ;(window as unknown as { __prevented: string[] }).__prevented = []
    window.addEventListener('keydown', (e) => {
      if (e.defaultPrevented) (window as unknown as { __prevented: string[] }).__prevented.push(e.code)
    })
  })
  const probe = page.locator('#probe')
  await probe.focus()
  for (const k of ['Alt+Shift+BracketRight', 'Alt+Shift+BracketLeft', 'Alt+Shift+KeyW', 'Alt+KeyN', 'Alt+Digit1', 'Alt+Digit9', 'Alt+Comma']) {
    await page.keyboard.press(k)
  }
  await probe.pressSequentially('’”„ñ¡,')
  await expect(probe).toHaveValue('’”„ñ¡,')
  expect(new URL(page.url()).hash).toBe('#/about')
  await expect(tabStrip(page).locator('[data-drag-index]')).toHaveCount(tabsBefore)
  expect(await page.evaluate(() => (window as unknown as { __prevented: string[] }).__prevented)).toEqual([])

  // AltGr (Ctrl+Alt with AltGraph) types ś / ń: not the sidebar chord.
  await page.evaluate(() => {
    for (const [key, code] of [['ś', 'KeyS'], ['ń', 'KeyN']]) {
      document.getElementById('probe')!.dispatchEvent(
        new KeyboardEvent('keydown', { key, code, ctrlKey: true, altKey: true, modifierAltGraph: true, bubbles: true } as KeyboardEventInit),
      )
    }
  })
  await expect(sidebar(page)).toBeVisible()

  // ⌘K from the field opens the palette, as on the desktop.
  const m = await mod(page)
  await page.keyboard.press(`${m}+KeyK`)
  await expect(page.getByRole('combobox')).toBeFocused()
  // Behind the open palette (a dialog) ⌥1 does nothing.
  await page.keyboard.press('Alt+Digit1')
  await expect(page.getByRole('combobox')).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#/about')
})

test('Close tabs to the right that takes the split’s session ends the split', async ({ page }) => {
  await open(page, '#/about')
  await page.evaluate(() => {
    window.location.hash = '#/p/proj-demo/run/run-alpha'
  })
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  await page.keyboard.press(`${await mod(page)}+Backslash`)
  await expect(page.locator('.split-host.is-split')).toBeVisible()

  await tab(page, 'About').click({ button: 'right' })
  await page.getByRole('menuitem', { name: /close tabs to the right/i }).click()
  await expect(tab(page, 'demo-app')).toHaveCount(0)
  // No session left for the left half: the split ends on the tab that stayed.
  await expect(page.locator('.split-host.is-split')).toHaveCount(0)
  await expect(leftPane(page).locator('[data-pane-key="about"]')).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#/about')
})

test('the palette lists only the files of the session on screen', async ({ page }) => {
  await open(page, '#/p/proj-demo/run/run-alpha')
  // A list for another project's run (asked for by some other screen).
  await emitFrame(page, { kind: 'project_file_list', run_id: 'run-gamma', files: ['site/index.html'] })
  await page.keyboard.press(`${await mod(page)}+KeyP`)
  await expect(page.getByRole('combobox')).toBeFocused()
  await expect(page.getByRole('option', { name: /index\.html/ })).toHaveCount(0)
  await expect.poll(() => sentActions(page)).toContain('list_project_files')

  await emitFrame(page, { kind: 'project_file_list', run_id: 'run-alpha', files: ['src/login.ts'] })
  await expect(page.getByRole('option', { name: /login\.ts/ })).toBeVisible()
  await expect(page.getByRole('option', { name: /index\.html/ })).toHaveCount(0)
})

test('Disconnect forgets this browser’s tabs and the route', async ({ page }) => {
  await open(page, '#/p/proj-demo/run/run-alpha')
  await sidebar(page).getByTitle('Settings', { exact: true }).click()
  await expect(tab(page, 'demo-app')).toBeVisible()
  await leftPane(page).locator('[data-settings-section="devices"]').click()
  await leftPane(page).locator('[data-disconnect]').click()
  await page.getByRole('dialog').getByRole('button', { name: 'Disconnect' }).click()
  await expect(shell(page)).toHaveCount(0)
  expect(await page.evaluate(() => localStorage.getItem('devdy.workspaceTabs'))).toBeNull()
  expect(new URL(page.url()).hash).toBe('')
})
