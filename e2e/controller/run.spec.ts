// The desktop layout's session pane (mockup D2 / the run dock of D3): the
// shared run leaves over the fake Host. Screenshots are attached for review
// only (not compared): the desktop layout is still taking shape.
import { expect, test, type Page, type TestInfo } from '@playwright/test'
import { LINK, NOW, prepare } from './helpers'

const SIZES = { 1024: { width: 1024, height: 768 }, 1440: { width: 1440, height: 900 } }
const RUN = '/controller.html?fixture=default&layout=desktop#/p/proj-demo/run/run-alpha'

const pane = (page: Page, side: 'left' | 'right' = 'left') => page.locator(`[data-pane="${side}"] [data-pane-key="run"]`)
const corner = (page: Page) => page.getByRole('region', { name: 'Pending permission requests' })

type Sent = { action: string; run_id?: string; decision?: string; text?: string }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}
async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f), frame)
}
/** Like `prepare`, but the clock runs (from NOW): Vue drops a DOM event stamped
 * no later than its listener was attached, which a frozen `Date.now()` makes
 * every keydown that already passed a capture listener (the card's Esc guard). */
async function prepareRunningClock(page: Page): Promise<void> {
  await page.clock.install({ time: NOW })
  const token = { ...LINK, token: 'fake-session-token', last_used_at: NOW.getTime() }
  await page.addInitScript((t) => {
    localStorage.setItem('devdy.controller.session.v1', JSON.stringify(t))
  }, token)
}
async function drag(page: Page, type: 'dragenter' | 'dragleave' | 'drop', selector: string): Promise<void> {
  await page.evaluate(
    ([t, sel]) => {
      const dt = new DataTransfer()
      // A 1×1 PNG: only images go with a turn.
      const png = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNkYAAAAAYAAjCB0C8AAAAASUVORK5CYII='), (c) => c.charCodeAt(0))
      dt.items.add(new File([png], 'shot.png', { type: 'image/png' }))
      document.querySelector(sel)!.dispatchEvent(new DragEvent(t, { bubbles: true, cancelable: true, dataTransfer: dt }))
    },
    [type, selector] as const,
  )
}
async function attach(page: Page, info: TestInfo, name: string): Promise<void> {
  await info.attach(name, { body: await page.screenshot(), contentType: 'image/png' })
}

for (const [size, viewport] of Object.entries(SIZES)) {
  test.describe(`run pane @ ${size}`, () => {
    test.use({ viewport })

    test('history, rail and the corner stack render', async ({ page }, info) => {
      await prepare(page, { token: true })
      await page.goto(RUN)
      const run = pane(page)
      await expect(run.getByText('I found the problem').first()).toBeVisible()
      // The title bar and the project header.
      await expect(run.locator('.run-titlebar')).toContainText('Fix the login redirect')
      await expect(run.locator('.run-header h1')).toHaveText('demo-app')
      // The History rail lists the project's sessions only.
      const rail = run.locator('.run-history-list')
      await expect(rail.getByText('Add pagination to the orders API')).toBeVisible()
      await expect(rail.getByText('Review PR #42')).toHaveCount(0)
      await expect(rail.locator('.run-history-row.is-selected')).toContainText('Fix the login redirect')
      // Not split: the prompt waits in the corner stack, not docked.
      await expect(run.locator('.run-dock')).toHaveCount(0)
      await expect(corner(page).getByText('npm test -- --watch=false').first()).toBeVisible()
      // No desktop-only actions in the header.
      await expect(run.getByRole('button', { name: 'Open in VS Code' })).toHaveCount(0)
      expect((await sent(page)).some((c) => c.action === 'open_run' && c.run_id === 'run-alpha')).toBe(true)
      await attach(page, info, `run-${size}.png`)
    })

    test('a stream renders live and a turn goes out', async ({ page }) => {
      await prepare(page, { token: true })
      await page.goto(RUN)
      const run = pane(page)
      await expect(run.getByText('I found the problem').first()).toBeVisible()
      await emit(page, {
        kind: 'stream',
        run_id: 'run-alpha',
        event: { type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: 'Tests are green now.' }] } },
      })
      await expect(run.getByText('Tests are green now.')).toBeVisible()

      const input = run.locator('.run-composer textarea')
      await input.fill('Please also update the changelog')
      await input.press('Enter')
      await expect.poll(async () => (await sent(page)).find((c) => c.text === 'Please also update the changelog')?.action).toBeTruthy()
      // Echoed once the Host acked it; the draft is cleared.
      await expect(run.getByText('Please also update the changelog')).toBeVisible()
      await expect(input).toHaveValue('')
    })

    test('a run that finished while the tab was hidden is seen once it is back', async ({ page }) => {
      await prepare(page, { token: true })
      await page.addInitScript(() => {
        let state: DocumentVisibilityState = 'hidden'
        Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => state })
        ;(window as unknown as { __setVisible: (v: boolean) => void }).__setVisible = (v) => {
          state = v ? 'visible' : 'hidden'
          document.dispatchEvent(new Event('visibilitychange'))
        }
      })
      // run-beta finished and was never seen.
      await page.goto('/controller.html?fixture=default&layout=desktop#/p/proj-demo/run/run-beta')
      await expect(pane(page).locator('.run-titlebar')).toContainText('Add pagination to the orders API')
      await page.waitForTimeout(300)
      const seen = async () => (await sent(page)).filter((c) => c.action === 'run_seen' && c.run_id === 'run-beta').length
      expect(await seen()).toBe(0)
      await page.evaluate(() => (window as unknown as { __setVisible: (v: boolean) => void }).__setVisible(true))
      await expect.poll(seen).toBeGreaterThan(0)
    })

    test('the drop overlay follows the drag across children and clears', async ({ page }) => {
      await prepare(page, { token: true })
      await page.goto(RUN)
      const run = pane(page)
      await expect(run.getByText('I found the problem').first()).toBeVisible()
      const hint = run.getByText('Drop files to attach to the conversation')
      const root = '[data-pane-key="run"]'
      const field = `${root} .run-composer textarea`
      await drag(page, 'dragenter', root)
      await drag(page, 'dragenter', field)
      await drag(page, 'dragleave', root)
      await expect(hint).toBeVisible()
      await drag(page, 'dragleave', field)
      await expect(hint).toHaveCount(0)
      await drag(page, 'dragenter', field)
      await drag(page, 'drop', field)
      await expect(hint).toHaveCount(0)
      await expect(run.locator('.run-composer img[src^="data:image/png"]')).toHaveCount(1)
    })

    test('the corner answers with the right decision; a broker prompt has no Always', async ({ page }, info) => {
      await prepareRunningClock(page)
      await page.goto(RUN)
      const stack = corner(page)
      await expect(stack.getByText('npm test -- --watch=false').first()).toBeVisible()
      await expect(stack.getByRole('button', { name: 'Always', exact: true })).toBeVisible()
      await stack.getByRole('button', { name: 'Allow', exact: true }).click()
      await expect
        .poll(async () => (await sent(page)).find((c) => c.action === 'respond_permission')?.decision)
        .toBe('allow_once')

      // The Host confirms: the card leaves. A broker prompt (gh / ssh …) comes next.
      await emit(page, { kind: 'permission_resolved', run_id: 'run-alpha', request_id: 'req-1', accepted: true })
      await emit(page, {
        kind: 'permission_request',
        run_id: 'run-alpha',
        request_id: 'req-broker',
        tool: 'Bash',
        input: { command: 'gh pr view 42' },
        once_only: true,
      })
      await expect(stack.getByText('gh pr view 42').first()).toBeVisible()
      await expect(stack.getByRole('button', { name: 'Always', exact: true })).toHaveCount(0)
      await attach(page, info, `corner-${size}.png`)
      // Keyboard: Esc in the front card denies once.
      await stack.locator('.prompt-attention').focus()
      await page.keyboard.press('Escape')
      await expect
        .poll(async () => (await sent(page)).filter((c) => c.action === 'respond_permission').map((c) => c.decision))
        .toEqual(['allow_once', 'deny_once'])
    })

    test('split: the prompt docks in its session, not in the corner', async ({ page }, info) => {
      await prepare(page, { token: true })
      await page.addInitScript(() => {
        localStorage.setItem(
          'devdy.workspaceTabs',
          JSON.stringify({
            version: 3,
            entries: [
              { type: 'project', projectId: 'proj-demo', lastRunId: 'run-alpha' },
              { type: 'page', path: '/dashboard' },
            ],
            split: true,
            left: 'project:proj-demo',
            right: 'page:/dashboard',
          }),
        )
      })
      await page.goto(RUN)
      const left = pane(page, 'left')
      const dock = left.locator('.run-dock')
      await expect(dock).toBeVisible()
      await expect(dock.getByText('npm test -- --watch=false').first()).toBeVisible()
      // Docked: no composer under it, nothing in the corner.
      await expect(left.locator('.run-composer')).toHaveCount(0)
      await expect(corner(page)).toHaveCount(0)
      // Sessions sit on the left; the other half shows another screen.
      await expect(page.locator('[data-pane="right"] [data-pane-key="dashboard"]')).toBeVisible()
      await attach(page, info, `split-${size}.png`)
      // The composer is hidden behind the dock: a dropped file goes nowhere.
      await drag(page, 'dragenter', '[data-pane="left"] [data-pane-key="run"]')
      await expect(left.getByText('Drop files to attach to the conversation')).toHaveCount(0)
      await drag(page, 'drop', '[data-pane="left"] [data-pane-key="run"]')
      await dock.getByRole('button', { name: 'Deny', exact: true }).click()
      await expect
        .poll(async () => (await sent(page)).find((c) => c.action === 'respond_permission')?.decision)
        .toBe('deny_once')
    })
  })
}
