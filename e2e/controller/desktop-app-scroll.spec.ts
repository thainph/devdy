// Where a session opens in the desktop app's RunView (`index.html` over a mocked
// Tauri IPC): at its newest output, or — left mid-way less than 30 minutes ago
// with nothing new — back where the reader was (src/lib/sessionLanding.ts).
// The web counterpart is session-scroll.spec.ts.
import { expect, test, type Page } from '@playwright/test'
import { NOW } from './helpers'

const A = '/projects/p1/run/run-a'
const B = '/projects/p1/run/run-b'

async function boot(page: Page): Promise<void> {
  await page.clock.setFixedTime(NOW)
  await page.addInitScript(() => {
    localStorage.setItem('devdy.locale', 'en')
    const callbacks: Record<number, unknown> = {}
    let seq = 0
    const run = (id: string, title: string) => ({
      id, project_id: 'p1', repo_id: null, run_type: 'session', ref_number: null, status: 'done', engine: 'claude', model: null,
      model_pin: null, input_path: null, output_path: null, session_id: id, claude_account_id: null, started_at: '2026-06-01T08:00:00Z',
      finished_at: '2026-06-01T09:00:00Z', created_at: '2026-06-01T08:00:00Z', last_activity_at: '2026-06-01T09:00:00Z', title,
      pinned: false, protected: false,
    })
    const project = { id: 'p1', name: 'demo', path: '/work/demo', github_account_ids: [], gitlab_account_ids: [], created_at: '2026-01-01T00:00:00Z' }
    const extra = () => Number(sessionStorage.getItem('extra') ?? 0)
    // Each record takes 1000 bytes of the log.
    const log = (id: string) => {
      const out: string[] = []
      const msg = (role: string, content: unknown) => out.push(JSON.stringify({ type: role, message: { role, content } }))
      for (let i = 1; i <= 100; i++) {
        msg('user', `Prompt ${i} of ${id}`)
        msg('assistant', [{ type: 'text', text: `Answer ${i} of ${id}.` }])
      }
      if (id === 'run-a') for (let i = 1; i <= extra(); i++) msg('assistant', [{ type: 'text', text: `New ${i}` }])
      return out
    }
    const page = (id: string, from: number, to: number, more: boolean, cursor: number) => ({
      records: log(id).slice(from, to), cursor: cursor * 1000, has_more: more, preamble: null,
      revision: { source: 'conventional', path: `/log/${id}`, size: log(id).length * 1000, mtime_ns: extra(), transcript_size: null, transcript_mtime_ns: null, file_id: id },
    })
    const answers: Record<string, (a: Record<string, never>) => unknown> = {
      get_settings: () => ({ language: 'en', default_engine: 'claude' }),
      list_projects: () => [project],
      list_runs: () => [run('run-a', 'Session A'), run('run-b', 'Session B')],
      attach_run_log: () => ({ live: false, seq: null, end: null, page: null }),
      get_run_log_page: (a) => {
        const end = a.before === undefined || a.before === null ? log(a.runId).length : a.before / 1000
        const start = Math.max(0, end - (a.limit ?? 80))
        return page(a.runId, start, end, start > 0, start)
      },
      get_run_log_forward: (a) => {
        const start = a.after / 1000
        const end = Math.min(log(a.runId).length, start + (a.limit ?? 120))
        return page(a.runId, start, end, end < log(a.runId).length, end)
      },
      get_run_user_records: (a) => ({
        records: log(a.runId).map((json, i) => ({ json, offset: i * 1000 })).filter((r) => r.json.startsWith('{"type":"user"')),
      }),
      engines_status: () => [],
      get_run_tool_records: () => ({ records: [] }),
      get_run_bash_records: () => ({ records: [] }),
      'plugin:event|listen': (a) => a.handler,
    }
    Object.assign(window, {
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
        transformCallback: (f: unknown) => ((callbacks[++seq] = f), seq),
        unregisterCallback() {},
        convertFileSrc: (p: string) => p,
        invoke: async (cmd: string, args: Record<string, never> = {}) =>
          answers[cmd] ? answers[cmd](args) : /^(list_|get_.*s$)/.test(cmd) ? [] : null,
      },
    })
  })
}

const scroller = (page: Page) => page.locator('.stream-log').locator('..')
const metrics = (page: Page) =>
  scroller(page).evaluate((el) => ({ top: Math.round(el.scrollTop), dist: Math.round(el.scrollHeight - el.scrollTop - el.clientHeight) }))
/** Through the app's own router, as its tabs and lists do. */
const go = (page: Page, path: string) =>
  page.evaluate((p) => {
    type App = { config: { globalProperties: { $router: { push: (p: string) => void } } } }
    ;(document.querySelector('#app') as unknown as { __vue_app__: App }).__vue_app__.config.globalProperties.$router.push(p)
  }, path)
const first = (page: Page) =>
  scroller(page).evaluate((el) => {
    const top = el.getBoundingClientRect().top
    const turn = [...el.querySelectorAll('[data-user-turn]')].find((n) => n.getBoundingClientRect().top >= top)
    return { text: turn?.textContent?.match(/Prompt \d+ of run-\w/)?.[0], at: Math.round(turn!.getBoundingClientRect().top - top) }
  })

async function expectAtLatest(page: Page, last = 'Answer 100 of run-a.'): Promise<void> {
  await expect(page.locator('.stream-log').getByText(last, { exact: true })).toBeInViewport()
  await page.waitForTimeout(500)
  expect((await metrics(page)).dist).toBeLessThanOrEqual(2)
}
type Spot = Awaited<ReturnType<typeof first>>
async function readMidway(page: Page, up: number): Promise<Spot> {
  await page.goto(A)
  await expectAtLatest(page)
  await scroller(page).hover()
  for (let left = up; left > 0; left -= 600) {
    await page.mouse.wheel(0, -Math.min(600, left))
    await page.waitForTimeout(120)
  }
  await page.waitForTimeout(600)
  return first(page)
}
async function expectBackAt(page: Page, spot: Spot): Promise<void> {
  await expect.poll(async () => (await first(page)).text).toBe(spot.text)
  await page.waitForTimeout(800)
  const now = await first(page)
  expect(now.text).toBe(spot.text)
  expect(Math.abs(now.at - spot.at)).toBeLessThanOrEqual(2)
}
const away = async (page: Page, path: string) => {
  await go(page, path)
  if (path === B) await expectAtLatest(page, 'Answer 100 of run-b.')
  else await expect(page.locator('.stream-log')).toHaveCount(0)
  // Past the grace a transcript is kept for (RELEASE_GRACE_MS).
  await page.waitForTimeout(3300)
}

test.use({ viewport: { width: 1300, height: 800 } })
test.beforeEach(({ page }) => boot(page))

test('opens at the latest, also after another screen or session', async ({ page }) => {
  await page.goto(A)
  await expectAtLatest(page)
  for (const path of ['/about', B]) {
    await away(page, path)
    await go(page, A)
    await expectAtLatest(page)
  }
})

for (const path of ['/about', B]) {
  // 5000: above the first page, so older records have to come back too.
  for (const up of [700, 5000]) {
    test(`left ${up}px up for ${path}: back at the same spot, then Latest`, async ({ page }) => {
      const spot = await readMidway(page, up)
      await away(page, path)
      await page.clock.setFixedTime(new Date(NOW.getTime() + 20 * 60_000))
      await go(page, A)
      await expectBackAt(page, spot)
      // Vue drops a click stamped no later than its handler: move the frozen clock.
      await page.clock.setFixedTime(new Date(NOW.getTime() + 21 * 60_000))
      await page.getByRole('button', { name: 'Latest' }).click()
      await expectAtLatest(page)
    })
  }
}

test('left mid-way and reloaded: back at the same spot', async ({ page }) => {
  const spot = await readMidway(page, 700)
  await page.reload()
  await expectBackAt(page, spot)
})

test('left mid-way over 30 minutes ago: opens at the latest', async ({ page }) => {
  await readMidway(page, 700)
  await away(page, '/about')
  await page.clock.setFixedTime(new Date(NOW.getTime() + 31 * 60_000))
  await go(page, A)
  await expectAtLatest(page)
})

test('left mid-way and new content came in: opens at the latest', async ({ page }) => {
  await readMidway(page, 700)
  await away(page, '/about')
  await page.evaluate(() => sessionStorage.setItem('extra', '3'))
  await go(page, A)
  await expectAtLatest(page, 'New 3')
})

test('expanding something at the end does not pull the view down', async ({ page }) => {
  await page.goto(A)
  await expectAtLatest(page)
  const { top } = await metrics(page)
  // Stands in for a tool step unfolding under the click.
  const last = page.locator('.stream-log').getByText('Answer 100 of run-a.', { exact: true })
  await last.evaluate((el) => el.addEventListener('click', () => (el.style.paddingBottom = '600px')))
  await last.click()
  await page.waitForTimeout(500)
  expect((await metrics(page)).top).toBe(top)
  await expect(page.getByRole('button', { name: 'Latest' })).toBeVisible()
})
