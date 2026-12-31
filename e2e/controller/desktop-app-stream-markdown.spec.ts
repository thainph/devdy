// A long markdown answer streaming into the desktop app's RunView (`index.html`
// over a mocked Tauri IPC, `run:events` pushed by hand), chat motion on — the
// reveal swaps the message's HTML every frame and fades the new tail in.
//
// It must read as one steady message: the streaming entry and its markdown are
// never replaced, a block that was fully shown never fades again, and the
// transcript pinned to the bottom never steps back up. The fade must only move
// or swap whole text nodes (src/lib/streamFade.ts): WebKit — the desktop app's
// engine — mis-scrolls a pinned transcript a line or more when a text node is
// edited in place (`splitText`, `normalize`), which made long answers bounce
// up and down every frame. Chromium doesn't show that bounce, so the spy on
// those calls is what guards it here.
import { expect, test, type Page } from '@playwright/test'
import { NOW } from './helpers'

const BLOCKS = [
  '## Diagnosis\n\nThe redirect target was read **before** the session cookie was written, so `redirectTo()` saw the old session.',
  '| Step | Before | After |\n|---|---|---|\n| 1 | read target | write cookie |\n| 2 | write cookie | read target |\n| 3 | redirect | redirect |',
  '- Changes\n  - Read the target after the cookie write\n  - Keep the fallback to `/home`\n- Tests\n  - Cold start with no cookie\n  - Expired cookie',
  '```ts\nexport function login(req: Request) {\n  setCookie(req)\n  const target = redirectTo(req)\n  return redirect(target)\n}\n```',
  '### Notes\n\n1. **Ordering** matters because the session is created lazily.\n2. The `fallback` path is unchanged.\n3. See *auth/session.ts* for the helper.',
  'With this ordering the session exists before the redirect is computed. '.repeat(6),
]
// Two rounds, each line's first long word suffixed so no two blocks read alike.
const ANSWER = [0, 1]
  .map((i) => BLOCKS.map((b) => b.split('\n').map((l) => l.replace(/([A-Za-z]{4,})/, `$1${i}`)).join('\n')).join('\n\n'))
  .join('\n\n')

async function boot(page: Page): Promise<void> {
  await page.clock.setFixedTime(NOW)
  await page.addInitScript(() => {
    localStorage.setItem('devdy.locale', 'en')
    // Count in-place text edits under a message's markdown.
    const edits = { split: 0, normalize: 0 }
    const inMarkdown = (n: Node) => !!(n.nodeType === Node.ELEMENT_NODE ? (n as Element) : n.parentElement)?.closest('.markdown-output')
    const split = Text.prototype.splitText
    Text.prototype.splitText = function (this: Text, offset: number) {
      if (inMarkdown(this)) edits.split++
      return split.call(this, offset)
    }
    const normalize = Node.prototype.normalize
    Node.prototype.normalize = function (this: Node) {
      if (inMarkdown(this)) edits.normalize++
      return normalize.call(this)
    }
    const callbacks: Record<number, (e: unknown) => void> = {}
    const handlers: Record<string, number> = {}
    let seq = 0
    const run = {
      id: 'run-a', project_id: 'p1', repo_id: null, run_type: 'session', ref_number: null, status: 'running', engine: 'claude', model: null,
      model_pin: null, input_path: null, output_path: null, session_id: 'run-a', claude_account_id: null, started_at: '2026-06-01T08:00:00Z',
      finished_at: null, created_at: '2026-06-01T08:00:00Z', last_activity_at: '2026-06-01T09:00:00Z', title: 'Session A',
      pinned: false, protected: false,
    }
    const project = { id: 'p1', name: 'demo', path: '/work/demo', github_account_ids: [], gitlab_account_ids: [], created_at: '2026-01-01T00:00:00Z' }
    const records: string[] = []
    for (let i = 1; i <= 6; i++) {
      records.push(JSON.stringify({ type: 'user', message: { role: 'user', content: `Prompt ${i}` } }))
      records.push(JSON.stringify({ type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text: `Answer ${i}. `.repeat(20) }] } }))
    }
    records.push(JSON.stringify({ type: 'user', message: { role: 'user', content: 'Fix the login redirect' } }))
    const revision = { source: 'conventional', path: '/log/run-a', size: records.length * 1000, mtime_ns: 1, transcript_size: null, transcript_mtime_ns: null, file_id: 'run-a' }
    const pageOf = () => ({ records, cursor: 0, has_more: false, preamble: null, revision })
    const answers: Record<string, (a: Record<string, unknown>) => unknown> = {
      get_settings: () => ({ language: 'en', default_engine: 'claude' }),
      list_projects: () => [project],
      list_runs: () => [run],
      get_run: () => run,
      attach_run_log: () => ({ live: true, seq: 0, end: records.length * 1000, page: pageOf() }),
      get_run_log_page: () => pageOf(),
      get_run_log_forward: () => ({ ...pageOf(), records: [] }),
      get_run_user_records: () => ({ records: [] }),
      engines_status: () => [],
      get_run_tool_records: () => ({ records: [] }),
      get_run_bash_records: () => ({ records: [] }),
      'plugin:event|listen': (a) => {
        handlers[a.event as string] = a.handler as number
        return a.handler
      },
    }
    let emitSeq = 0
    Object.assign(window, {
      __edits: edits,
      __emitRun: (events: unknown[]) => {
        const h = handlers['run:events:run-a']
        if (h) callbacks[h]({ event: 'run:events:run-a', id: h, payload: { seq: ++emitSeq, events } })
        return !!h
      },
      __TAURI_EVENT_PLUGIN_INTERNALS__: { unregisterListener() {} },
      __TAURI_INTERNALS__: {
        metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main', windowLabel: 'main' } },
        transformCallback: (f: (e: unknown) => void) => ((callbacks[++seq] = f), seq),
        unregisterCallback() {},
        convertFileSrc: (p: string) => p,
        invoke: async (cmd: string, args: Record<string, unknown> = {}) =>
          answers[cmd] ? answers[cmd](args) : /^(list_|get_.*s$)/.test(cmd) ? [] : null,
      },
    })
  })
}

test.use({ viewport: { width: 1280, height: 800 }, reducedMotion: 'no-preference' })

test('a long markdown answer streams in place, without re-fades or the transcript stepping back', async ({ page }) => {
  test.setTimeout(60_000)
  await boot(page)
  await page.goto('/projects/p1/run/run-a')
  await expect(page.getByText('Fix the login redirect').first()).toBeVisible()
  await expect.poll(() => page.evaluate(() => (window as unknown as { __emitRun: (e: unknown[]) => boolean }).__emitRun([]))).toBe(true)

  const r = await page.evaluate(async (text) => {
    const emit = (window as unknown as { __emitRun: (e: unknown[]) => boolean }).__emitRun
    const ev = (event: unknown) => ({ type: 'stream_event', parent_tool_use_id: null, event })
    const log = document.querySelector('.stream-log')!
    let scroller = log.parentElement
    while (scroller && !/auto|scroll/.test(getComputedStyle(scroller).overflowY)) scroller = scroller.parentElement
    const out = { frames: 0, entrySwaps: 0, mdSwaps: 0, refades: [] as string[], backs: [] as string[], fadeSpans: 0, fadedBlocks: 0 }
    let entry: Element | null = null
    let md: Element | null = null
    let lastTop = -1
    const shown = new Set<string>()
    let sampling = true
    const lastEntry = () => Array.from(log.querySelectorAll(':scope > [data-entry]')).at(-1) ?? null
    const frame = () => {
      out.frames++
      const e = lastEntry()
      if (entry && e !== entry) out.entrySwaps++
      entry = e
      const m = e?.querySelector('.markdown-output') ?? null
      if (md && m && m !== md) out.mdSwaps++
      if (m) md = m
      if (m) {
        if (m.querySelector('span[data-stream-fade]')) out.fadeSpans++
        for (const b of m.querySelectorAll<HTMLElement>(':scope > *, li, tr')) {
          const txt = (b.textContent ?? '').trim()
          if (txt.length < 12) continue
          let o = 1
          for (let n: HTMLElement | null = b; n && n !== m; n = n.parentElement) o *= parseFloat(getComputedStyle(n).opacity)
          const key = `${b.tagName}:${txt.slice(0, 40)}`
          if (o >= 0.99) shown.add(key)
          else {
            out.fadedBlocks++
            if (o < 0.9 && shown.has(key) && out.refades.length < 10) out.refades.push(`${key} at ${o.toFixed(2)}`)
          }
        }
      }
      if (scroller) {
        const top = scroller.scrollTop
        if (lastTop >= 0 && top < lastTop - 2 && out.backs.length < 10) out.backs.push(`${Math.round(lastTop)}→${Math.round(top)}`)
        lastTop = top
      }
      if (sampling) requestAnimationFrame(frame)
    }
    emit([ev({ type: 'message_start', message: {} }), ev({ type: 'content_block_start', index: 0, content_block: { type: 'text', text: '' } })])
    requestAnimationFrame(frame)
    // The drain batches per ~40 ms: each push carries a few token deltas.
    for (let i = 0, k = 0; i < text.length; ) {
      const batch: unknown[] = []
      for (let j = 0; j < 3 && i < text.length; j++, k++) {
        const n = 3 + ((k * 7) % 9)
        batch.push(ev({ type: 'content_block_delta', index: 0, delta: { type: 'text_delta', text: text.slice(i, i + n) } }))
        i += n
      }
      emit(batch)
      await new Promise((res) => setTimeout(res, 40))
    }
    await new Promise((res) => setTimeout(res, 800))
    sampling = false
    const streamed = { entry, md }
    emit([ev({ type: 'content_block_stop', index: 0 }), { type: 'assistant', message: { role: 'assistant', content: [{ type: 'text', text }] } }])
    await new Promise((res) => setTimeout(res, 400))
    const finalEntry = lastEntry()
    const finalMd = finalEntry?.querySelector('.markdown-output')
    return {
      ...out,
      edits: (window as unknown as { __edits: { split: number; normalize: number } }).__edits,
      settledInPlace: finalEntry === streamed.entry && finalMd === streamed.md,
      spansLeft: finalMd?.querySelectorAll('span[data-stream-fade]').length ?? -1,
      settledText: finalMd?.textContent ?? '',
    }
  }, ANSWER)

  // The fades really ran (otherwise the rest proves nothing).
  expect(r.fadeSpans).toBeGreaterThan(10)
  expect(r.fadedBlocks).toBeGreaterThan(0)
  expect(r.entrySwaps).toBe(0)
  expect(r.mdSwaps).toBe(0)
  expect(r.refades).toEqual([])
  expect(r.backs).toEqual([])
  expect(r.edits).toEqual({ split: 0, normalize: 0 })
  expect(r.settledInPlace).toBe(true)
  expect(r.spansLeft).toBe(0)
  expect(r.settledText).toContain('With1 this ordering the session exists')
})
