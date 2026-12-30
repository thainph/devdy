// The phone session view's chat motion (fixture: fixtures/phone-motion.json —
// run-alpha running, a finished Read + Grep before its first answer). The rest
// of the suite runs under reduced motion, where the phone renders exactly as it
// did without motion (phone.spec.ts screenshots); here motion is on, and the
// assertions read classes / attributes / computed styles, never screenshots.
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

async function emit(page: Page, frame: unknown): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f), frame)
}
const stream = (event: unknown) => ({ kind: 'stream', run_id: 'run-alpha', event })
const assistant = (content: unknown[]) => stream({ type: 'assistant', message: { role: 'assistant', content } })
const toolUse = (id: string, name: string, input: unknown) => assistant([{ type: 'tool_use', id, name, input }])
const toolResult = (id: string, content: string) =>
  stream({ type: 'user', message: { role: 'user', content: [{ type: 'tool_result', tool_use_id: id, content }] } })
const text = (t: string) => assistant([{ type: 'text', text: t }])

async function openSession(page: Page): Promise<void> {
  await prepare(page, { token: true })
  await page.goto('/controller.html?fixture=phone-motion')
  await page.getByText('Fix the login redirect').first().click()
  await expect(page.getByText('I found the problem').first()).toBeVisible()
}
const log = (page: Page) => page.locator('.stream-log')
/** The log's direct entries (StreamLogChunk adds no wrapper). */
const entries = (page: Page) => page.locator('.stream-log > [data-entry]')

test.use({ viewport: PHONE, reducedMotion: 'no-preference' })

test('motion is on: history folds into a summary, nothing replays as new', async ({ page }) => {
  await openSession(page)
  await expect(page.locator('.app-shell.phone-motion')).toHaveCount(1)
  await expect(log(page)).toHaveClass(/stream-log--motion/)
  await expect(log(page)).toHaveClass(/stream-log--live/)
  // The Read + Grep run before the answer is one closed summary line.
  const head = page.locator('.stream-log > [data-fold-role="head"]')
  await expect(head).toHaveAttribute('data-fold', 'closed')
  await expect(page.locator('.stream-log > [data-fold-role="row"]')).toHaveAttribute('data-fold', 'closed')
  const summary = head.locator('.step-group-head')
  await expect(summary).toHaveText('Read 1 file, searched 1 time')
  await expect(summary).toHaveAttribute('aria-expanded', 'false')
  // History rendered on open never rises in.
  await expect(page.locator('.stream-log > [data-enter]')).toHaveCount(0)
  // Tap: the steps open, tap again: closed.
  await summary.click()
  await expect(head).toHaveAttribute('data-fold', 'open')
  await expect(summary).toHaveAttribute('aria-expanded', 'true')
  await summary.click()
  await expect(head).toHaveAttribute('data-fold', 'closed')
})

test('live entries rise in, the status line says what runs, a finished run folds', async ({ page }) => {
  await openSession(page)
  const status = page.locator('.stream-status-label')
  await expect(status).toHaveText('Thinking')
  // The plain "thinking…" indicator is replaced by the status line.
  await expect(page.locator('.thinking-text')).toHaveCount(0)

  await emit(page, toolUse('tu-3', 'Read', { file_path: '/work/demo-app/src/auth/session.ts' }))
  await expect(status).toHaveText('Reading session.ts')
  const read = entries(page).and(page.locator('[data-tool-id="tu-3"]'))
  await expect(read).toHaveAttribute('data-enter', 'rise')
  await expect(read).toHaveAttribute('data-live', '')
  await expect(read).toHaveAttribute('data-status', 'pending')

  await emit(page, toolResult('tu-3', 'export const session = {}'))
  await emit(page, toolUse('tu-4', 'Edit', {
    file_path: '/work/demo-app/src/auth/login.ts',
    old_string: 'const target = redirectTo()\nsetCookie()',
    new_string: 'setCookie()\nconst target = redirectTo()',
  }))
  await expect(status).toHaveText('Editing login.ts')
  await emit(page, toolResult('tu-4', 'ok'))
  await emit(page, text('Moved the redirect read after the cookie write.'))
  await expect(page.getByText('Moved the redirect read after the cookie write.')).toBeVisible()

  // The live Read + Edit run folds shut (open first, closed a frame later).
  const heads = page.locator('.stream-log > [data-fold-role="head"]')
  await expect(heads).toHaveCount(2)
  await expect(heads.nth(1)).toHaveAttribute('data-fold', 'closed')
  await expect(heads.nth(1).locator('.step-group-head')).toHaveText('Read 1 file, edited 1 file')
  // The answer that closed the run rose in too.
  const answer = entries(page).filter({ hasText: 'Moved the redirect read after the cookie write.' })
  await expect(answer).toHaveAttribute('data-enter', 'rise')
  expect(await answer.evaluate((el) => getComputedStyle(el).animationName)).toBe('motion-rise')
  // Opened, the Edit shows its diff counts (counted up from 0 while live).
  await heads.nth(1).locator('.step-group-head').click()
  const edit = entries(page).and(page.locator('[data-tool-id="tu-4"]'))
  await expect(edit).toHaveAttribute('data-fold', 'open')
  await expect(edit).toHaveAttribute('data-live', '')
  await expect(edit).toContainText('+1−1')
})

test('a user message slides up as a bubble', async ({ page }) => {
  await openSession(page)
  await emit(page, stream({ type: 'user', message: { role: 'user', content: 'Also add a regression test.' } }))
  const bubble = page.locator('.stream-log > [data-enter="bubble"]')
  await expect(bubble).toHaveCount(1)
  await expect(bubble).toContainText('Also add a regression test.')
  const anim = await bubble.locator('.user-bubble').evaluate((el) => getComputedStyle(el).animationName)
  expect(anim).toBe('motion-bubble')
})

test('shimmer plays only while the page is visible and focused', async ({ page }) => {
  await openSession(page)
  const label = page.locator('.stream-status-label')
  await expect(label).toBeVisible()
  const playState = () => label.evaluate((el) => getComputedStyle(el).animationPlayState)
  const active = () => page.evaluate(() => document.documentElement.hasAttribute('data-window-active'))
  // windowActivity needs no Tauri: focus + visibility of a plain browser page.
  await page.evaluate(() => window.dispatchEvent(new Event('focus')))
  await expect.poll(active).toBe(true)
  await expect.poll(playState).toBe('running')
  // The phone locks / switches app: the page is hidden.
  await page.evaluate(() => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'hidden' })
    document.dispatchEvent(new Event('visibilitychange'))
  })
  await expect.poll(active).toBe(false)
  await expect.poll(playState).toBe('paused')
  // Back: running again.
  await page.evaluate(() => {
    Object.defineProperty(document, 'visibilityState', { configurable: true, get: () => 'visible' })
    document.dispatchEvent(new Event('visibilitychange'))
  })
  await expect.poll(active).toBe(true)
  await expect.poll(playState).toBe('running')
})

test('composer: a focus ring, Send fades in with its icon turning', async ({ page }) => {
  await openSession(page)
  const field = page.locator('.phone-composer-field')
  const box = field.locator('textarea')
  await box.focus()
  await expect.poll(() => field.evaluate((el) => getComputedStyle(el).boxShadow)).toContain('3px')
  // Running with nothing typed: only Stop. Typing brings Send in.
  await expect(page.getByRole('button', { name: 'Send', exact: true })).toHaveCount(0)
  await box.fill('Also add a regression test.')
  const send = page.getByRole('button', { name: 'Send', exact: true })
  await expect(send).toBeVisible()
  await expect(send).toHaveClass(/composer-action/)
})

test('permission sheet slides up with an amber pulse, fades out when answered', async ({ page }) => {
  await openSession(page)
  await emit(page, {
    kind: 'permission_request', run_id: 'run-alpha', request_id: 'req-motion', tool: 'Bash',
    input: { command: 'npm test -- --watch=false', description: 'Run the test suite' }, cwd: '/work/demo-app',
  })
  const sheet = page.locator('.phone-perm-sheet')
  await expect(sheet).toBeVisible()
  expect(await sheet.evaluate((el) => getComputedStyle(el).animationName)).toBe('phone-sheet-up')
  expect(await sheet.evaluate((el) => getComputedStyle(el, '::after').animationName)).toBe('motion-nudge')
  // Waiting on the user: the status line says so.
  await expect(page.locator('.stream-status-label')).toHaveText('Waiting for your permission')
  // The composer is replaced while the sheet is up, and back once answered.
  await expect(page.locator('.phone-composer-field')).toHaveCount(0)
  await page.getByRole('button', { name: 'Deny' }).first().click()
  await expect(sheet).toHaveCount(0)
  await expect(page.locator('.phone-composer-field')).toBeVisible()
})

test('Newest: appears when scrolled up, glides back down', async ({ page }) => {
  await openSession(page)
  for (let i = 0; i < 12; i++) await emit(page, text(`Progress note ${i}: still working on the redirect fix, nothing to report yet.`))
  await expect(page.getByText('Progress note 11')).toBeInViewport()
  const main = page.locator('main').filter({ has: page.locator('.stream-log') })
  await main.evaluate((el) => el.scrollTo({ top: 0 }))
  const newest = page.locator('.phone-newest')
  await expect(newest).toBeVisible()
  await newest.click()
  await expect(newest).toHaveCount(0)
  await expect.poll(() => main.evaluate((el) => Math.round(el.scrollHeight - el.scrollTop - el.clientHeight))).toBeLessThanOrEqual(2)
  await expect(page.getByText('Progress note 11')).toBeInViewport()
})

test.describe('under reduced motion', () => {
  test.use({ reducedMotion: 'reduce' })

  test('the phone renders without motion: no folding, plain indicator', async ({ page }) => {
    await openSession(page)
    await expect(page.locator('.app-shell.phone-motion')).toHaveCount(0)
    await expect(log(page)).not.toHaveClass(/stream-log--motion/)
    await expect(page.locator('.step-group-head')).toHaveCount(0)
    await expect(page.locator('.stream-log > [data-fold]')).toHaveCount(0)
    await expect(page.locator('.stream-status-label')).toHaveCount(0)
    await expect(page.locator('.thinking-text')).toBeVisible()
  })
})
