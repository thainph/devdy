// The desktop layout's Messages panel over the Host's whole-session prompt
// index (`prompt-index` fixture: run-alpha has 40 prompts, prompt N's record
// at byte N×1000, prompt 7 images only; the tail page holds prompts 31–40).
// A prompt outside the loaded window opens a window at its record, which then
// pages older / newer and joins the tail; Latest goes back to the live tail.
import { expect, test, type Page } from '@playwright/test'
import { prepare } from './helpers'

const RUN = '/controller.html?fixture=prompt-index&layout=desktop#/p/proj-demo/run/run-alpha'

const pane = (page: Page) => page.locator('[data-pane="left"] [data-pane-key="run"]')
const transcript = (page: Page) => pane(page).locator('.run-column')

type Cursor = { from?: number; until?: number; before?: number; log_id?: string; limit?: number }
type Sent = { action: string; run_id?: string; history?: Cursor }
async function sent(page: Page): Promise<Sent[]> {
  return page.evaluate(() => (window as unknown as { __controllerFake?: { sent: Sent[] } }).__controllerFake?.sent ?? [])
}
async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f), frame)
}
/** The last `request_history` sent with a cursor. */
async function lastHistory(page: Page): Promise<Cursor | undefined> {
  return (await sent(page)).filter((c) => c.action === 'request_history' && c.history).pop()?.history
}
function lines(a: number, b: number): string[] {
  const out: string[] = []
  for (let i = a; i <= b; i++) {
    out.push(JSON.stringify({ type: 'user', message: { role: 'user', content: `Prompt ${i}: step ${i} of the long refactor` } }))
    out.push(JSON.stringify({ type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: `Answer ${i} done.` }] } }))
  }
  return out
}
/** Answer a forward page holding prompts a..b. */
async function fromPage(page: Page, a: number, b: number, opts: { mode?: string; hasNewer?: boolean } = {}): Promise<void> {
  await emit(page, {
    kind: 'history_page',
    run_id: 'run-alpha',
    lines: lines(a, b),
    done: true,
    mode: opts.mode ?? 'from',
    start: a * 1000,
    end: (b + 1) * 1000,
    has_older: a > 1,
    has_newer: opts.hasNewer ?? true,
    log_id: 'L1',
  })
}
async function openMessages(page: Page) {
  const run = pane(page)
  await expect(run.getByText('Answer 40 done.')).toBeVisible()
  await run.getByRole('button', { name: 'Open Messages' }).click()
  return run.getByRole('region', { name: 'Messages' })
}

test.use({ viewport: { width: 1440, height: 900 } })

test('the panel lists every prompt of the session, not only the loaded ones', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  const panel = await openMessages(page)
  expect((await sent(page)).some((c) => c.action === 'run_prompt_index' && c.run_id === 'run-alpha')).toBe(true)
  const rows = panel.locator('[data-seq]')
  await expect(rows).toHaveCount(40)
  await expect(rows.first()).toContainText('Prompt 1: step 1')
  // An images-only prompt shows the desktop's placeholder.
  await expect(panel.locator('[data-seq="6"]')).toContainText('(no text)')
  await expect(rows.last()).toContainText('Prompt 40')
})

test('jumping to an unloaded prompt opens a window there that pages both ways and joins the tail', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  const panel = await openMessages(page)
  const chat = transcript(page)
  await expect(chat.getByText('Prompt 2: step 2')).toHaveCount(0)

  // Prompt 2: a window opened at its record, ending at the tail's start.
  await panel.locator('[data-seq="1"]').click()
  await expect.poll(() => lastHistory(page)).toMatchObject({ from: 2000, until: 31000, log_id: 'L1' })
  await fromPage(page, 2, 11)
  await expect(chat.getByText('Prompt 2: step 2')).toBeInViewport()
  await expect(chat.getByText('Answer 40 done.')).toHaveCount(0)
  await expect(panel.locator('[data-seq="1"]')).toHaveAttribute('aria-current', 'true')
  await expect(chat.getByRole('button', { name: 'Load older messages' })).toBeVisible()
  await expect(chat.getByRole('button', { name: 'Load newer messages' })).toBeVisible()
  // Latest is offered while a mid-log window is shown.
  await expect(pane(page).getByRole('button', { name: 'Latest' })).toBeVisible()

  // ⌘⌥↑ steps to prompt 1, outside the window: the index drives it too.
  await chat.getByText('Prompt 2: step 2').hover()
  await page.keyboard.press('Meta+Alt+ArrowUp')
  await expect.poll(() => lastHistory(page)).toMatchObject({ from: 1000, until: 31000 })
  await fromPage(page, 1, 1)
  await expect(chat.getByText('Prompt 1: step 1')).toBeInViewport()
  await expect(chat.getByRole('button', { name: 'Load older messages' })).toHaveCount(0)

  // Load newer up to the tail's start: one window again, the newer pager gone.
  await chat.getByRole('button', { name: 'Load newer messages' }).click()
  await expect.poll(() => lastHistory(page)).toMatchObject({ from: 2000, until: 31000 })
  await fromPage(page, 2, 30)
  await expect(chat.getByRole('button', { name: 'Load newer messages' })).toHaveCount(0)
  await expect(chat.getByText('Answer 40 done.')).toHaveCount(1)
  await expect(chat.getByText('Prompt 1: step 1')).toHaveCount(1)
  // Still where the reader was.
  await expect(chat.getByText('Prompt 1: step 1')).toBeInViewport()
})

test('load older above a jumped window, then Latest returns to the live tail', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN)
  const panel = await openMessages(page)
  const chat = transcript(page)
  await panel.locator('[data-seq="19"]').click()
  await expect.poll(() => lastHistory(page)).toMatchObject({ from: 20000, until: 31000 })
  await fromPage(page, 20, 24)
  await expect(chat.getByText('Prompt 20: step 20')).toBeInViewport()

  await chat.getByRole('button', { name: 'Load older messages' }).click()
  await expect.poll(() => lastHistory(page)).toMatchObject({ before: 20000, log_id: 'L1' })
  await fromPage(page, 15, 19, { mode: 'before' })
  await expect(chat.getByText('Prompt 15: step 15')).toHaveCount(1)
  // The reader stays on what they were reading.
  await expect(chat.getByText('Prompt 20: step 20')).toBeInViewport()

  // Live output keeps landing in the tail meanwhile, out of sight.
  await emit(page, {
    kind: 'stream',
    run_id: 'run-alpha',
    event: { type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: 'Live while away.' }] } },
  })
  await expect(chat.getByText('Live while away.')).toHaveCount(0)

  await pane(page).getByRole('button', { name: 'Latest' }).click()
  await expect(chat.getByText('Live while away.')).toBeInViewport()
  await expect(chat.getByText('Prompt 20: step 20')).toHaveCount(0)
  await expect(chat.getByRole('button', { name: 'Load newer messages' })).toHaveCount(0)
  // A prompt of the tail is scrolled to, no request.
  const before = (await sent(page)).length
  await panel.locator('[data-seq="34"]').click()
  await expect(chat.getByText('Prompt 35: step 35')).toBeInViewport()
  expect((await sent(page)).slice(before).some((c) => c.action === 'request_history')).toBe(false)
})

test('an older Host without the index lists the loaded prompts only', async ({ page }) => {
  await prepare(page, { token: true })
  await page.goto(RUN.replace('fixture=prompt-index', 'fixture=prompt-index&dropFeatures=prompt_index'))
  const panel = await openMessages(page)
  await expect(panel.locator('[data-seq]')).toHaveCount(10)
  await expect(panel.locator('[data-seq]').first()).toContainText('Prompt 31')
  expect((await sent(page)).some((c) => c.action === 'run_prompt_index')).toBe(false)
  await panel.locator('[data-seq="0"]').click()
  await expect(transcript(page).getByText('Prompt 31: step 31')).toBeInViewport()
  expect((await sent(page)).some((c) => c.history?.from !== undefined)).toBe(false)
})
