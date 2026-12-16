// Where a session opens in the desktop layout (`prompt-index` fixture): at its
// newest output, or — left mid-way less than 30 minutes ago with nothing new
// and nothing waiting — back where the reader was (src/lib/sessionLanding.ts).
import { expect, test, type Page } from '@playwright/test'
import { NOW, prepare } from './helpers'

const BASE = '/controller.html?fixture=prompt-index&layout=desktop#'
const ALPHA = '/p/proj-demo/run/run-alpha'
const BETA = '/p/proj-demo/run/run-beta'
const INBOX = '/pr-inbox'

const go = (page: Page, hash: string) => page.evaluate((h) => void (location.hash = `#${h}`), hash)
async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f), frame)
}
const assistant = (text: string) => ({ type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text }] } })
/** The catch-up page a Host answers a reopened run with. */
const catchUp = (n: number) => ({
  kind: 'history_page', run_id: 'run-alpha', done: true, mode: 'after', start: 41_000, end: 41_000 + n * 1000,
  has_older: true, has_newer: false, log_id: 'L1',
  lines: Array.from({ length: n }, (_, i) => JSON.stringify(assistant(`Caught up ${i}`))),
})

async function metrics(page: Page): Promise<{ top: number; dist: number } | null> {
  return page.evaluate(() => {
    const el = document.querySelector('[data-pane-key="run"] .run-column .stream-log')?.parentElement
    return el ? { top: Math.round(el.scrollTop), dist: Math.round(el.scrollHeight - el.scrollTop - el.clientHeight) } : null
  })
}
const answer = (page: Page, n: number) => page.locator('.run-column').getByText(`Answer ${n} done.`)
async function expectAtLatest(page: Page): Promise<void> {
  await expect(answer(page, 40)).toBeVisible()
  await page.waitForTimeout(500) // past every late re-anchoring frame
  expect((await metrics(page))!.dist).toBeLessThanOrEqual(2)
}
/** Open run-alpha and scroll up; the resulting position. */
async function readMidway(page: Page): Promise<number> {
  await page.goto(BASE + ALPHA)
  await expectAtLatest(page)
  await answer(page, 40).hover()
  await page.mouse.wheel(0, -400)
  await expect.poll(async () => (await metrics(page))!.dist).toBeGreaterThan(300)
  await page.waitForTimeout(500) // captured once scrolling settled
  return (await metrics(page))!.top
}
async function expectBackAt(page: Page, top: number): Promise<void> {
  await expect(answer(page, 35)).toBeVisible()
  await page.waitForTimeout(500)
  expect(Math.abs((await metrics(page))!.top - top)).toBeLessThanOrEqual(2)
}

test.use({ viewport: { width: 1440, height: 700 } })
test.beforeEach(({ page }) => prepare(page, { token: true }))

test('opens at the latest: deep link, reload, after another screen or session', async ({ page }) => {
  await page.goto(BASE + ALPHA)
  await expectAtLatest(page)
  await page.reload()
  await expectAtLatest(page)
  for (const away of [INBOX, BETA]) {
    await go(page, away)
    await expect(answer(page, 40)).toHaveCount(0)
    await go(page, ALPHA)
    await expectAtLatest(page)
  }
})

test('a session opened at the latest follows new output', async ({ page }) => {
  await page.goto(BASE + ALPHA)
  await expectAtLatest(page)
  for (let i = 0; i < 12; i++) await emit(page, { kind: 'stream', run_id: 'run-alpha', event: assistant(`Live ${i}`) })
  await expect(page.locator('.run-column').getByText('Live 11')).toBeInViewport()
})

for (const [name, away] of [['another screen', INBOX], ['another session', BETA]] as const) {
  test(`left mid-way for ${name}: back at the same spot, Latest one click away`, async ({ page }) => {
    const top = await readMidway(page)
    await go(page, away)
    await expect(answer(page, 40)).toHaveCount(0)
    await page.clock.setFixedTime(new Date(NOW.getTime() + 20 * 60_000))
    await go(page, ALPHA)
    await expectBackAt(page, top)
    await page.getByRole('button', { name: 'Latest' }).click()
    await expectAtLatest(page)
  })
}

test('left mid-way and reloaded: back at the same spot', async ({ page }) => {
  const top = await readMidway(page)
  await page.reload()
  await expectBackAt(page, top)
})

test('the 30 minutes count from leaving, not from the last scroll', async ({ page }) => {
  const top = await readMidway(page)
  await page.clock.setFixedTime(new Date(NOW.getTime() + 60 * 60_000))
  await go(page, INBOX)
  await expect(answer(page, 40)).toHaveCount(0)
  await page.clock.setFixedTime(new Date(NOW.getTime() + 80 * 60_000))
  await go(page, ALPHA)
  await expectBackAt(page, top)
})

test('left mid-way over 30 minutes ago: opens at the latest', async ({ page }) => {
  await readMidway(page)
  await go(page, INBOX)
  await expect(answer(page, 40)).toHaveCount(0)
  await page.clock.setFixedTime(new Date(NOW.getTime() + 31 * 60_000))
  await go(page, ALPHA)
  await expectAtLatest(page)
})

test('left mid-way, waiting for a permission: opens at the latest', async ({ page }) => {
  await readMidway(page)
  await go(page, INBOX)
  await emit(page, { kind: 'permission_request', run_id: 'run-alpha', request_id: 'req-s', tool: 'Bash', input: { command: 'ls' }, cwd: '/work/demo-app' })
  await go(page, ALPHA)
  await expectAtLatest(page)
})

test('new content caught up right after reopening: opens at the latest', async ({ page }) => {
  const top = await readMidway(page)
  await go(page, INBOX)
  await expect(answer(page, 40)).toHaveCount(0)
  await go(page, ALPHA)
  await expectBackAt(page, top)
  await emit(page, catchUp(8))
  await expect(page.locator('.run-column').getByText('Caught up 7')).toBeInViewport()
})

test('new content never moves a reader who already scrolled', async ({ page }) => {
  const top = await readMidway(page)
  await go(page, INBOX)
  await expect(answer(page, 40)).toHaveCount(0)
  await go(page, ALPHA)
  await expectBackAt(page, top)
  await answer(page, 35).hover()
  await page.mouse.wheel(0, -60)
  await expect.poll(async () => (await metrics(page))!.top).toBeLessThan(top - 30)
  const now = (await metrics(page))!.top
  await emit(page, catchUp(8))
  await expect(page.locator('.run-column').getByText('Caught up 7')).toBeAttached()
  await page.waitForTimeout(300)
  expect(Math.abs((await metrics(page))!.top - now)).toBeLessThanOrEqual(2)
})

test('following waits while text in the transcript is selected', async ({ page }) => {
  await page.goto(BASE + ALPHA)
  await expectAtLatest(page)
  const { top } = (await metrics(page))!
  await answer(page, 40).dblclick()
  for (let i = 0; i < 12; i++) await emit(page, { kind: 'stream', run_id: 'run-alpha', event: assistant(`Live ${i}`) })
  await expect(page.locator('.run-column').getByText('Live 11')).toBeAttached()
  await page.waitForTimeout(300)
  expect((await metrics(page))!.top).toBe(top)
})
