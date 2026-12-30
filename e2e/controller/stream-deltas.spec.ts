// Live partial-message text deltas (host feature `stream_deltas`, fixture:
// fixtures/stream-deltas.json — phone-motion's running run-alpha on a Host
// that sends deltas). The Host merges a text block's deltas per ~80 ms; here
// they are replayed through the fake connection with jitter, and the answer
// must grow progressively (revealed per frame, not per delta) and end equal to
// the complete message, which replaces the streamed entry (no duplicate).
import { expect, test, type Page } from '@playwright/test'
import { PHONE, prepare } from './helpers'

const RUN = 'run-alpha'
const stream = (event: unknown) => ({ kind: 'stream', run_id: RUN, event })
const partial = (event: unknown) => stream({ type: 'stream_event', event, parent_tool_use_id: null })
const START = partial({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } })

// Plain words (no Markdown markers), so every prefix renders as a prefix.
const FINAL =
  'The redirect target was read before the session cookie was written, so the first request after login ' +
  'still saw the old anonymous session and bounced back to the sign in page. Reading the target after ' +
  'the cookie write fixes it, and the new test covers a cold start with no cookie at all.'
const CHUNKS = FINAL.match(/.{1,24}/g) ?? []

const lastEntryText = (page: Page) =>
  page.evaluate(() => {
    const all = document.querySelectorAll<HTMLElement>('.stream-log > [data-entry]')
    return all[all.length - 1]?.querySelector<HTMLElement>('.markdown-output')?.innerText.trim() ?? ''
  })

/**
 * Emit the deltas ~80 ms apart (±40 ms jitter) from inside the page, sampling
 * the last entry's text length every animation frame meanwhile.
 */
async function streamDeltas(page: Page): Promise<number[]> {
  return page.evaluate(async (chunks) => {
    const fake = (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake
    const samples: number[] = []
    let sampling = true
    const sample = () => {
      const all = document.querySelectorAll<HTMLElement>('.stream-log > [data-entry]')
      samples.push(all[all.length - 1]?.querySelector<HTMLElement>('.markdown-output')?.innerText.trim().length ?? 0)
      if (sampling) requestAnimationFrame(sample)
    }
    requestAnimationFrame(sample)
    for (let i = 0; i < chunks.length; i++) {
      fake.emit({
        kind: 'stream',
        run_id: 'run-alpha',
        event: {
          type: 'stream_event',
          parent_tool_use_id: null,
          event: { type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: chunks[i] } },
        },
      })
      await new Promise((r) => setTimeout(r, 40 + ((i * 37) % 80)))
    }
    // Let the reveal catch up with the last delta.
    await new Promise((r) => setTimeout(r, 700))
    sampling = false
    return samples
  }, CHUNKS)
}

async function expectProgressiveThenComplete(page: Page): Promise<void> {
  await page.evaluate((f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f), START)
  const samples = await streamDeltas(page)
  // It grew, never shrank, and in many more steps than there were deltas:
  // revealed per frame, not dumped per frame received.
  for (let i = 1; i < samples.length; i++) expect(samples[i]).toBeGreaterThanOrEqual(samples[i - 1])
  const distinct = new Set(samples.filter((n) => n > 0)).size
  expect(distinct).toBeGreaterThan(CHUNKS.length)
  // The streamed text is the answer so far.
  expect(await lastEntryText(page)).toBe(FINAL)

  // The complete message replaces the streamed entry in place.
  await page.evaluate(
    (f) => (window as unknown as { __controllerFake: { emit: (f: unknown) => void } }).__controllerFake.emit(f),
    stream({ type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: FINAL }] } }),
  )
  await expect.poll(() => lastEntryText(page)).toBe(FINAL)
  await expect(page.locator('.stream-log > [data-entry]', { hasText: 'bounced back to the sign in page' })).toHaveCount(1)
}

test.describe('phone', () => {
  test.use({ viewport: PHONE, reducedMotion: 'no-preference' })

  test('text deltas stream in progressively and settle into the complete message', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto('/controller.html?fixture=stream-deltas')
    await page.getByText('Fix the login redirect').first().click()
    await expect(page.getByText('I found the problem').first()).toBeVisible()
    await expectProgressiveThenComplete(page)
  })
})

test.describe('desktop browser', () => {
  test.use({ viewport: { width: 1440, height: 900 }, reducedMotion: 'no-preference' })

  test('text deltas stream in progressively and settle into the complete message', async ({ page }) => {
    await prepare(page, { token: true })
    await page.goto(`/controller.html?fixture=stream-deltas&layout=desktop#/p/proj-demo/run/${RUN}`)
    await expect(page.getByText('I found the problem').first()).toBeVisible()
    await expectProgressiveThenComplete(page)
  })
})
