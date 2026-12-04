// Regressions from the desktop-layout final review (remote-desktop-web-final-review):
// the layout choice, the list pane in split view, selection kept in the URL, the
// file pane's run, the pending pill on a worker's prompt, composer attachments,
// links the browser follows by itself, feature checks, and the page's CSP.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

const WIDE = { width: 1440, height: 900 }
const shell = (page: Page) => page.locator('.ctl-desktop-shell')
const leftPane = (page: Page) => page.locator('[data-pane="left"]')
const rightPane = (page: Page) => page.locator('[data-pane="right"]')
const sidebar = (page: Page) => page.locator('.app-sidebar')
const corner = (page: Page) => page.getByRole('region', { name: 'Pending permission requests' })

type Sent = { action: string; run_id?: string; path?: string; request_id?: string; item_id?: string }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}
async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => window.__controllerFake!.emit(f), frame)
}
async function refuse(page: Page, action: string, reason: string): Promise<void> {
  await page.evaluate(([a, r]) => {
    window.__controllerFake!.refuse[a] = r
  }, [action, reason] as const)
}
/** The modifier the shell treats as ⌘ (as in shell.spec.ts). */
async function mod(page: Page): Promise<'Meta' | 'Control'> {
  const mac = await page.evaluate(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } }
    return /mac|iphone|ipad|ipod/i.test(nav.userAgentData?.platform || navigator.platform || navigator.userAgent)
  })
  return mac ? 'Meta' : 'Control'
}

// ── #1 / #2: the layout choice ────────────────────────────────────────────────

test('Phone chosen on a wide window: the phone Setting menu leads back to auto', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=default&layout=auto#/settings')
  await expect(shell(page)).toBeVisible()
  await leftPane(page).getByRole('button', { name: /^Layout/ }).click()
  await leftPane(page).getByText('Always use the phone layout').click()
  await expect(shell(page)).toHaveCount(0)

  await page.getByRole('tab', { name: 'More' }).click()
  await page.getByRole('button', { name: /^Settings/ }).last().click()
  const back = page.getByTestId('layout-use-auto')
  await expect(back).toContainText('Use the automatic layout')
  await back.click()
  await expect(shell(page)).toBeVisible()
  expect(await page.evaluate(() => localStorage.getItem('devdy.controller.layout'))).toBeNull()
})

test('the auto layout on a phone shows no layout row', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(PHONE)
  await page.goto('/controller.html?fixture=default')
  await page.getByRole('tab', { name: 'More' }).click()
  await page.getByRole('button', { name: /^Settings/ }).last().click()
  await expect(page.getByText('This device', { exact: true })).toBeVisible()
  await expect(page.getByTestId('layout-use-auto')).toHaveCount(0)
})

test('Desktop chosen: the desktop layout also below 1024px', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 900, height: 800 })
  await page.goto('/controller.html?fixture=default&layout=desktop')
  await expect(shell(page)).toBeVisible()
  await expect(page.locator('html')).toHaveClass(/ctl-desktop/)
  await page.setViewportSize({ width: 700, height: 800 })
  await expect(shell(page)).toBeVisible()
  // Auto again: the phone layout below 1024px.
  await page.goto('/controller.html?fixture=default&layout=auto')
  await expect(shell(page)).toHaveCount(0)
})

// ── #3: the list pane in a narrow (split) half ────────────────────────────────

for (const width of [1024, 1280]) {
  test(`split at ${width}: a hidden list can be brought back from the empty detail`, async ({ page }) => {
    await prepare(page, { token: true })
    await page.setViewportSize({ width, height: 800 })
    await page.goto('/controller.html?fixture=listdetail&layout=desktop#/p/proj-demo/run/run-alpha')
    await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
    await page.keyboard.press(`${await mod(page)}+Backslash`)
    await expect(page.locator('.split-host.is-split')).toBeVisible()
    await sidebar(page).getByTitle('Todos', { exact: true }).click()
    const todos = rightPane(page).locator('[data-pane-key="todos"]')
    await expect(todos.getByText('Pick a task on the left to read it.')).toBeVisible()
    const peek = todos.locator('[data-list-peek]')
    await expect(peek).toBeVisible()
    await peek.click()
    await expect(page.getByText('Review the API design doc')).toBeVisible()
  })
}

test('Slack: the empty detail offers the list back too', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize({ width: 1024, height: 800 })
  await page.goto('/controller.html?fixture=listdetail&layout=desktop#/p/proj-demo/run/run-alpha')
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  await page.keyboard.press(`${await mod(page)}+Backslash`)
  await expect(page.locator('.split-host.is-split')).toBeVisible()
  await sidebar(page).getByTitle('Slack threads', { exact: true }).click()
  const slack = rightPane(page).locator('[data-pane-key="slack"]')
  await expect(slack.getByText('Pick a thread on the left')).toBeVisible()
  await expect(slack.locator('[data-list-peek]')).toBeVisible()
})

// ── #4: no raw i18n keys on failures ──────────────────────────────────────────

test('a failed load or action never shows a raw i18n key', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=listdetail&layout=desktop#/todos')
  await expect(page.getByText('Review the API design doc')).toBeVisible()
  await refuse(page, 'todo_list', 'failed')
  await refuse(page, 'slack_threads_list', 'failed')
  await refuse(page, 'slack_thread_get', 'failed')
  await page.evaluate(() => window.__controllerFake!.reconnect())
  await page.evaluate(() => {
    window.location.hash = '#/slack'
  })
  const slack = leftPane(page).locator('[data-pane-key="slack"]')
  // The fixture only ever answers with thread-1: another thread's read is refused.
  await slack.getByRole('button', { name: /Design review/i }).click()
  await expect(slack.getByText('Could not load this.')).toBeVisible()
  await expect(slack.getByText('Retry', { exact: true })).toBeVisible()
  await expect(page.locator('body')).not.toContainText(/\bcommon\.[a-zA-Z]+/)
})

// ── #15: the picked item is in the URL ────────────────────────────────────────

test('Slack: the picked thread survives a reload; a thread loading says so', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=listdetail&layout=desktop#/slack')
  const slack = leftPane(page).locator('[data-pane-key="slack"]')
  await slack.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(slack.getByText('alice')).toBeVisible()
  await expect.poll(() => new URL(page.url()).hash).toContain('id=thread-1')
  await page.reload()
  await expect(leftPane(page).locator('[data-pane-key="slack"]').getByText('alice')).toBeVisible()

  // The fixture answers only for thread-1: another stays loading, never "pick one".
  await leftPane(page).locator('[data-pane-key="slack"]').getByRole('button', { name: /Design review/i }).click()
  await expect(leftPane(page).locator('[data-pane-key="slack"]').getByText('Loading…')).toBeVisible()
  await expect(leftPane(page).getByText('Pick a thread on the left')).toHaveCount(0)
})

test('Todos: the picked task survives a reload', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=listdetail&layout=desktop#/todos')
  await leftPane(page).getByText('Update the CHANGELOG').click()
  await expect.poll(() => new URL(page.url()).hash).toContain('id=todo-2')
  await page.reload()
  await expect(leftPane(page).getByRole('heading', { name: 'Update the CHANGELOG' }).or(
    leftPane(page).locator('section').getByText('Update the CHANGELOG'),
  ).first()).toBeVisible()
  await expect(leftPane(page).getByText('Pick a task on the left to read it.')).toHaveCount(0)
})

// ── #6a / #14 / #16: the file pane ────────────────────────────────────────────

test('a file tab reads through its own run, keeps no Host path in the URL, and survives a reload', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=default&layout=desktop#/p/proj-demo/run/run-alpha')
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  await page.keyboard.press(`${await mod(page)}+KeyP`)
  await expect.poll(async () => (await sent(page)).some((c) => c.action === 'list_project_files')).toBe(true)
  await emit(page, { kind: 'project_file_list', run_id: 'run-alpha', files: ['src/login.ts'] })
  await page.getByRole('option', { name: /login\.ts/ }).first().click()

  const reads = async () => (await sent(page)).filter((c) => c.action === 'read_project_file')
  await expect.poll(async () => (await reads()).length).toBe(1)
  const first = (await reads())[0]
  expect(first.run_id).toBe('run-alpha')
  await emit(page, {
    kind: 'project_file', run_id: 'run-alpha', request_id: first.request_id, path: 'src/login.ts', rel_path: 'src/login.ts',
    size: 20, file_kind: 'text', content: 'export const login = 1', truncated: false, mime: null, data_base64: null, error: null,
  })
  await expect(leftPane(page).getByText('export const login = 1')).toBeVisible()
  const hash = new URL(page.url()).hash
  expect(hash).toContain('runId=run-alpha')
  expect(hash).not.toContain('projectPath')
  expect(decodeURIComponent(hash)).not.toContain('/work/')

  // Another project's session, then back to the file tab: still run-alpha's file.
  await page.evaluate(() => {
    window.location.hash = '#/p/proj-site/run/run-delta'
  })
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  await page.goBack()
  await expect(leftPane(page).locator('[data-pane-key="file"]')).toBeVisible()
  await expect.poll(async () => (await reads()).length).toBe(2)
  expect((await reads()).map((c) => c.run_id)).toEqual(['run-alpha', 'run-alpha'])

  // A reload reads it again, for the same run (not "open a session first").
  await page.reload()
  await expect(leftPane(page).locator('[data-pane-key="file"]')).toBeVisible()
  await expect.poll(async () => (await reads()).map((c) => c.run_id)).toEqual(['run-alpha'])
  await expect(page.getByText('Open a session first')).toHaveCount(0)
})

test('the file pane stops its spinner when its path goes away mid-read', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=default&layout=desktop#/file?path=src%2Fslow.ts&runId=run-alpha')
  const file = leftPane(page).locator('[data-pane-key="file"]')
  await expect(file.getByText(/Loading src\/slow\.ts/)).toBeVisible()
  await page.evaluate(() => {
    window.location.hash = '#/file?runId=run-alpha'
  })
  await expect(file.locator('.animate-spin')).toHaveCount(0)
})

// ── #6b: the pending pill on a worker's prompt ────────────────────────────────

test("the pending pill brings a worker's hidden card forward in its conductor's session", async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=default&layout=desktop#/projects')
  const pill = page.locator('.app-titlebar').getByRole('button', { name: /waiting/i })
  await expect(pill).toContainText('1')
  // run-alpha's own prompt is answered; a worker of run-alpha asks.
  await emit(page, { kind: 'permission_resolved', run_id: 'run-alpha', request_id: 'req-1', accepted: true })
  await emit(page, {
    kind: 'permission_request', run_id: 'run-worker', request_id: 'req-w', tool: 'Bash',
    input: { command: 'ls -la /tmp/worker' }, cwd: '/work/demo-app', conductor_run_id: 'run-alpha',
  })
  await expect(corner(page).getByText('ls -la /tmp/worker').first()).toBeVisible()
  await corner(page).getByRole('button', { name: 'Hide — the request stays pending' }).first().click()
  await expect(corner(page).getByText('ls -la /tmp/worker')).toHaveCount(0)

  await pill.click()
  await expect(leftPane(page).locator('[data-pane-key="run"]')).toBeVisible()
  expect(new URL(page.url()).hash).toBe('#/p/proj-demo/run/run-alpha')
  await expect(corner(page).getByText('ls -la /tmp/worker').first()).toBeVisible()
})

// ── #6 / #17: composer attachments ────────────────────────────────────────────

const PNG_1PX = 'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII='

async function dropFile(page: Page, selector: string, file: { name: string; type: string; base64?: string; text?: string }) {
  await page.evaluate(
    ([sel, f]) => {
      const bytes = f.base64 ? Uint8Array.from(atob(f.base64), (c) => c.charCodeAt(0)) : new TextEncoder().encode(f.text ?? '')
      const dt = new DataTransfer()
      dt.items.add(new File([bytes], f.name, { type: f.type }))
      const el = document.querySelector(sel)!
      el.dispatchEvent(new DragEvent('dragenter', { bubbles: true, cancelable: true, dataTransfer: dt }))
      el.dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, dataTransfer: dt }))
    },
    [selector, file] as const,
  )
}

test('only images attach, and they survive a switch to another project tab', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=default&layout=desktop#/p/proj-demo/run/run-alpha')
  const run = leftPane(page).locator('[data-pane-key="run"]')
  await expect(run.getByText('I found the problem').first()).toBeVisible()
  const field = '[data-pane="left"] [data-pane-key="run"] .run-composer textarea'

  await dropFile(page, field, { name: 'report.pdf', type: 'application/pdf', text: '%PDF-1.4' })
  await expect(page.getByText(/report\.pdf is not an image/)).toBeVisible()
  await expect(run.locator('.run-composer').getByText('report.pdf')).toHaveCount(0)
  await expect(run.locator('input[type="file"]')).toHaveAttribute('accept', 'image/png,image/jpeg,image/gif,image/webp')

  await dropFile(page, field, { name: 'shot.png', type: 'image/png', base64: PNG_1PX })
  const thumbs = run.locator('.run-composer img[src^="data:image/png"]')
  await expect(thumbs).toHaveCount(1)

  await page.evaluate(() => {
    window.location.hash = '#/p/proj-site/run/run-delta'
  })
  await expect(run.locator('.run-titlebar')).toContainText('Upgrade the build toolchain')
  await expect(thumbs).toHaveCount(0)
  await page.goBack()
  await expect(run.locator('.run-titlebar')).toContainText('Fix the login redirect')
  await expect(thumbs).toHaveCount(1)
})

// ── #9: links the browser would follow by itself ──────────────────────────────

test('a middle-click on a non-https link opens nothing', async ({ page, context }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=default&layout=desktop#/p/proj-demo/run/run-alpha')
  const run = leftPane(page).locator('[data-pane-key="run"]')
  await expect(run.getByText('I found the problem').first()).toBeVisible()
  await emit(page, {
    kind: 'stream',
    run_id: 'run-alpha',
    event: { type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: 'See [plain](http://example.test/x) here.' }] } },
  })
  const link = run.getByRole('link', { name: 'plain' })
  await expect(link).toBeVisible()
  let opened = 0
  context.on('page', () => opened++)
  await link.click({ button: 'middle' })
  const prevented = await link.evaluate((a) => {
    const e = new MouseEvent('auxclick', { bubbles: true, cancelable: true, button: 1 })
    a.dispatchEvent(e)
    return e.defaultPrevented
  })
  expect(prevented).toBe(true)
  await page.waitForTimeout(300)
  expect(opened).toBe(0)
})

// ── #11: feature checks for an older Host ─────────────────────────────────────

test('an older Host (no processes_v2 / slack_actions) is not offered what it refuses', async ({ page }) => {
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=monitor&layout=desktop&dropFeatures=processes_v2#/processes')
  const procs = leftPane(page).locator('[data-pane-key="processes"]')
  await expect(procs.getByText('Fix the login redirect')).toBeVisible()
  await expect(procs.getByRole('button', { name: 'Stop all leftovers' })).toHaveCount(0)
  await expect(procs.getByRole('button', { name: 'Stop this process' })).toHaveCount(0)

  await page.goto('/controller.html?fixture=listdetail&layout=desktop&dropFeatures=slack_actions#/slack')
  const slack = leftPane(page).locator('[data-pane-key="slack"]')
  await slack.getByRole('button', { name: /Prod issue: orders API timeout/i }).click()
  await expect(slack.getByText('alice')).toBeVisible()
  await slack.getByRole('heading', { name: 'Prod issue: orders API timeout' }).click()
  await expect(slack.getByPlaceholder('Thread title…')).toHaveCount(0)
  await slack.getByRole('button', { name: 'More actions' }).click()
  await expect(page.getByRole('menuitem', { name: 'Copy ID' })).toBeVisible()
  await expect(page.getByRole('menuitem', { name: /Re-translate/ })).toHaveCount(0)
})

// ── #14: the page's Content Security Policy ───────────────────────────────────

test('the CSP is in place and nothing on the main screens violates it', async ({ page }) => {
  await page.addInitScript(() => {
    ;(window as unknown as { __csp: string[] }).__csp = []
    document.addEventListener('securitypolicyviolation', (e) => {
      ;(window as unknown as { __csp: string[] }).__csp.push(`${e.violatedDirective} ${e.blockedURI}`)
    })
  })
  await prepare(page, { token: true })
  await page.setViewportSize(WIDE)
  await page.goto('/controller.html?fixture=listdetail&layout=desktop#/dashboard')
  await expect(shell(page)).toBeVisible()
  expect(await page.locator('meta[http-equiv="Content-Security-Policy"]').getAttribute('content')).toContain("script-src 'self'")
  for (const hash of ['#/p/proj-demo/run/run-alpha', '#/slack', '#/todos', '#/notes', '#/radar', '#/processes', '#/settings']) {
    await page.evaluate((h) => {
      window.location.hash = h
    }, hash)
    await page.waitForTimeout(150)
  }
  await page.setViewportSize(PHONE)
  await page.waitForTimeout(300)
  expect(await page.evaluate(() => (window as unknown as { __csp: string[] }).__csp)).toEqual([])
})
