// Unit tests for lib/transcriptAttach.ts: the seq gate that splices a run's live
// events onto its log, orphan partial deltas, attach retries — and the parity
// test: a log read back gives the same transcript as the live events it came
// from.
// Run: node --test src/lib/__tests__/transcriptAttach.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { register } from 'node:module'

// The lib imports siblings without an extension (Vite style); resolve those to
// `.ts` so Node's type stripping can load the module graph.
register(
  'data:text/javascript,' +
    encodeURIComponent(`
      export async function resolve(spec, ctx, next) {
        try { return await next(spec, ctx) } catch (e) {
          if (spec.startsWith('.') && !/\\.[cm]?[jt]s$/.test(spec)) return next(spec + '.ts', ctx)
          throw e
        }
      }`),
)
const {
  LiveGate,
  attachWithRetry,
  liveEventsItem,
  liveOutputItem,
  applyLiveItem,
  applyOutputLine,
  emptyMeta,
  foldEventMeta,
  removeEntry,
  prependEntries,
} = await import('../transcriptAttach.ts')
const { parseStreamLogWindow, applyLogLines, newLogCursor, createStreamState, settlePartials, LOG_FOLD_LINES } =
  await import('../streamEvents.ts')

const ev = (seq, ...events) => ({ seq, kind: 'events', events })
const out = (seq, line, extra = {}) => ({ seq, kind: 'output', line, isStderr: false, ...extra })
const seqs = (items) => items.map((i) => i.seq)

test('payload shapes become items, with or without a stamp', () => {
  assert.deepEqual(liveEventsItem({ seq: 4, events: [{ type: 'a' }] }), { seq: 4, kind: 'events', events: [{ type: 'a' }] })
  assert.equal(liveEventsItem([{ type: 'a' }]).seq, Number.MAX_SAFE_INTEGER)
  assert.equal(liveEventsItem({ seq: 4, events: [] }), null)
  assert.equal(liveEventsItem(null), null)
  assert.deepEqual(liveOutputItem({ line: 'x', is_stderr: true, level: 'warn', seq: 9 }), {
    seq: 9, kind: 'output', line: 'x', isStderr: true, level: 'warn',
  })
})

test('the gate applies only what was stamped after the sync point', () => {
  const g = new LiveGate()
  // Idle: the first item wakes the view (the run went live) and is kept.
  assert.deepEqual(g.push(ev(3, { type: 'user' })), { apply: [], wake: true })
  g.hold()
  assert.deepEqual(g.push(ev(5, { type: 'assistant' })), { apply: [], wake: false })
  assert.deepEqual(g.push(out(7, 'note', { level: 'info' })), { apply: [], wake: false })
  assert.equal(g.buffered, 3)
  // The log read covers up to seq 5: only 7 is new.
  assert.deepEqual(seqs(g.open(5)), [7])
  assert.equal(g.state, 'open')
  assert.deepEqual(seqs(g.push(ev(8, { type: 'result' })).apply), [8])
  // Detached (the view jumped into the past): dropped, no wake.
  g.close('detached')
  assert.deepEqual(g.push(ev(9, { type: 'assistant' })), { apply: [], wake: false })
  // Idle again (the run ended): the next item wakes it.
  g.close('idle')
  assert.equal(g.push(ev(10, { type: 'user' })).wake, true)
})

test('unstamped emits of an older backend count as new', () => {
  const g = new LiveGate()
  g.hold()
  g.push(liveEventsItem([{ type: 'assistant' }]))
  assert.equal(g.open(100).length, 1)
})

const delta = (index, text, parent) => ({
  type: 'stream_event',
  ...(parent ? { parent_tool_use_id: parent } : {}),
  event: { type: 'content_block_delta', index, delta: { type: 'text_delta', text } },
})
const start = (index, parent) => ({
  type: 'stream_event',
  ...(parent ? { parent_tool_use_id: parent } : {}),
  event: { type: 'content_block_start', index, content_block: { type: 'text', text: '' } },
})
const stop = (index) => ({ type: 'stream_event', event: { type: 'content_block_stop', index } })

test('deltas of a block that started before the sync are dropped', () => {
  const g = new LiveGate()
  g.hold()
  g.push(ev(10, delta(0, 'tail of a block'), stop(0)))
  g.push(ev(11, start(1), delta(1, 'new'), { type: 'assistant' }))
  const [first, ...rest] = g.open(9)
  assert.deepEqual(rest, [])
  assert.deepEqual(first.events.map((e) => e.event?.type ?? e.type), ['content_block_start', 'content_block_delta', 'assistant'])
  // Still dropped once open, until that index starts again.
  assert.deepEqual(g.push(ev(12, delta(0, 'x'))).apply, [])
  assert.equal(g.push(ev(13, delta(1, 'y'))).apply.length, 1)
  // A new message resets which blocks are open.
  g.push(ev(14, { type: 'stream_event', event: { type: 'message_start' } }))
  assert.deepEqual(g.push(ev(15, delta(1, 'z'))).apply, [])
  // Blocks are per thread: a subagent's block 1 isn't the main thread's.
  g.push(ev(16, start(1, 'toolu_sub')))
  assert.deepEqual(g.push(ev(17, delta(1, 'main'))).apply, [])
  assert.equal(g.push(ev(18, delta(1, 'sub', 'toolu_sub'))).apply.length, 1)
})

test('an attach error is retried, never taken as "not live"', async () => {
  const sleeps = []
  const sleep = async (ms) => { sleeps.push(ms) }
  let calls = 0
  const flaky = async () => {
    calls++
    if (calls < 3) throw new Error('run is busy; try again')
    return { live: true, seq: 1 }
  }
  assert.deepEqual(await attachWithRetry(flaky, { cancelled: () => false, delays: [10, 20, 40], sleep }), {
    ok: true,
    value: { live: true, seq: 1 },
  })
  assert.deepEqual(sleeps, [10, 20])

  // Out of tries: an error outcome, not a "finished" one.
  const down = async () => { throw new Error('busy') }
  const r = await attachWithRetry(down, { cancelled: () => false, delays: [1, 1], sleep })
  assert.equal(r.ok, false)
  assert.equal(String(r.error), 'Error: busy')

  // live:false is an answer like any other.
  assert.deepEqual(await attachWithRetry(async () => ({ live: false }), { cancelled: () => false, sleep }), {
    ok: true,
    value: { live: false },
  })

  // The view moved on: nothing.
  let cancelled = false
  const slow = async () => { cancelled = true; throw new Error('busy') }
  assert.equal(await attachWithRetry(slow, { cancelled: () => cancelled, delays: [1], sleep }), null)
})

test('removing an echo keeps the tool index pointing at the right entries', () => {
  const echo = { kind: 'user', text: 'hi' }
  const tool = { kind: 'tool', id: 't1', name: 'Bash', input: {} }
  const target = { entries: [{ kind: 'text', text: 'a' }, echo, tool], toolIndex: new Map([['t1', 2]]) }
  assert.equal(removeEntry(target, echo), true)
  assert.equal(target.entries[target.toolIndex.get('t1')], tool)
  assert.equal(removeEntry(target, echo), false)
})

test('prepending older entries shifts the tool index', () => {
  const tool = { kind: 'tool', id: 'new', name: 'Bash', input: {} }
  const target = { entries: [tool], toolIndex: new Map([['new', 0]]) }
  const old = { kind: 'tool', id: 'old', name: 'Read', input: {} }
  prependEntries(target, { entries: [{ kind: 'text', text: 'x' }, old], toolIndex: new Map([['old', 1]]) })
  assert.equal(target.entries[target.toolIndex.get('new')], tool)
  assert.equal(target.entries[target.toolIndex.get('old')], old)
})

test('an output line folds like its log record', () => {
  const entries = []
  applyOutputLine(entries, 'a\nb\n', true) // a folded stderr flush
  applyOutputLine(entries, 'plain stdout', false)
  applyOutputLine(entries, 'x\ny', true, 'warn')
  assert.deepEqual(entries, [
    { kind: 'error', text: 'a' },
    { kind: 'error', text: 'b' },
    { kind: 'log', level: 'warn', text: 'x\ny', lines: 2 },
  ])
})

test('run meta follows init, usage, compaction and rate limits', () => {
  const meta = emptyMeta()
  foldEventMeta(meta, {
    type: 'system', subtype: 'init', model: 'claude-opus-5-5', session_id: 's1', slash_commands: ['compact'],
    rate_limits: { five_hour: { utilization: 12, resets_at: 1767225600 } },
  })
  assert.equal(meta.model, 'claude-opus-5-5')
  assert.equal(meta.sessionId, 's1')
  assert.deepEqual(meta.slashCommands, ['compact'])
  assert.equal(meta.rateLimit.fiveHour.utilization, 12)
  foldEventMeta(meta, { type: 'assistant', message: { usage: { input_tokens: 10, cache_read_input_tokens: 90, output_tokens: 5 } } })
  assert.ok(meta.contextTokens > 0)
  foldEventMeta(meta, { type: 'system', subtype: 'compact_boundary' })
  assert.equal(meta.contextTokens, 0)
})

// ── Parity ──────────────────────────────────────────────────────────────────
// Each step is one thing the drain does: the records it appends to the log and
// the emit the webview gets for it (see `drain_sidecar`): stream-json lines
// verbatim (partial deltas emitted only), `_devdy_log` as `[log:<level>]` per
// line (`[stderr]` at error level), sidecar errors and raw stderr as
// `[stderr]` per line — raw stderr folded into one multi-line emit per flush —
// and the warm-turn replay of `system.init` tagged `devdy_replayed`.
const TS = '2026-12-11T01:00:00.000Z'
const init = { type: 'system', subtype: 'init', model: 'claude-opus-5-5', session_id: 's1', cwd: '/p', tools: ['Bash'], slash_commands: ['compact'], timestamp: TS }
const user = { type: 'user', message: { role: 'user', content: 'list files' }, timestamp: TS }
const toolUse = { type: 'assistant', message: { content: [{ type: 'tool_use', id: 't1', name: 'Bash', input: { command: 'ls' } }], usage: { input_tokens: 3, cache_read_input_tokens: 100, output_tokens: 7 } }, timestamp: TS }
const toolResult = { type: 'user', message: { content: [{ type: 'tool_result', tool_use_id: 't1', content: 'a\nb' }] }, timestamp: TS }
const text = { type: 'assistant', message: { content: [{ type: 'text', text: 'Two files.' }] }, timestamp: TS }
const result = { type: 'result', subtype: 'success', duration_ms: 1200, num_turns: 2, result: 'Two files.', timestamp: TS }

const steps = [
  { log: [JSON.stringify(init)], live: ev(1, init) },
  { log: [JSON.stringify(user)], live: ev(2, user) },
  { log: [JSON.stringify(toolUse)], live: ev(3, toolUse) },
  { log: ['[log:info] codex trace one', '[log:info] codex trace two'], live: out(4, 'codex trace one\ncodex trace two', { level: 'info' }) },
  { log: ['[log:info] another'], live: out(5, 'another', { level: 'info' }) },
  { log: [JSON.stringify(toolResult)], live: ev(6, toolResult) },
  { log: ['[stderr] warn: a', '[stderr] warn: b', '[stderr] warn: c'], live: out(7, 'warn: a\nwarn: b\nwarn: c', { isStderr: true }) },
  { log: ['[stderr] sidecar: boom'], live: out(8, 'sidecar: boom', { isStderr: true, level: 'error' }) },
  { log: ['[stderr] error-level log line'], live: out(9, 'error-level log line', { isStderr: true, level: 'error' }) },
  // Partial deltas: emitted, never logged; the complete message replaces them.
  { log: [], live: ev(10, start(0), delta(0, 'Two '), delta(0, 'files.')) },
  { log: [JSON.stringify(text)], live: ev(11, text) },
  { log: [JSON.stringify(result)], live: ev(12, result) },
  { log: ['[stderr] ⚠ Budget reached: 100% of the subscription plan limit. New turns are blocked (override per turn to continue).'], live: out(13, '⚠ Budget reached: 100% of the subscription plan limit. New turns are blocked (override per turn to continue).', { isStderr: true, level: 'error' }) },
  // A warm turn: the replayed init, then the follow-up.
  { log: [JSON.stringify({ ...init, devdy_replayed: true })], live: ev(14, { ...init, devdy_replayed: true }) },
  { log: [JSON.stringify(user)], live: ev(15, user) },
]

/** Entries as rendered, minus what legitimately differs (receipt time, keys). */
function comparable(entries) {
  return JSON.parse(JSON.stringify(entries, (k, v) => (k === 'ts' ? undefined : v)))
}

function liveTranscript(items) {
  const target = createStreamState()
  const meta = emptyMeta()
  for (const it of items) applyLiveItem(target, meta, it, Date.parse(TS))
  settlePartials(target.entries)
  return { entries: target.entries, meta }
}

test('parity: the log reads back as the live events showed it', () => {
  const lines = steps.flatMap((s) => s.log)
  const disk = parseStreamLogWindow(lines)
  const live = liveTranscript(steps.map((s) => s.live))
  assert.deepEqual(comparable(live.entries), comparable(disk.entries))
  assert.equal(live.meta.contextTokens, disk.contextTokens)
  assert.equal(live.meta.model, disk.model)
})

test('parity: a sync anywhere splices log and live into the same transcript', () => {
  const lines = steps.flatMap((s) => s.log)
  const whole = comparable(parseStreamLogWindow(lines).entries)
  for (let cut = 0; cut <= steps.length; cut++) {
    // The view attached after step `cut`: the log up to there, then live.
    const g = new LiveGate()
    g.hold()
    for (const s of steps) g.push(s.live)
    const state = createStreamState()
    const meta = emptyMeta()
    applyLogLines(state, steps.slice(0, cut).flatMap((s) => s.log), newLogCursor())
    const syncSeq = cut === 0 ? 0 : steps[cut - 1].live.seq
    for (const it of g.open(syncSeq)) applyLiveItem(state, meta, it, Date.parse(TS))
    settlePartials(state.entries)
    assert.deepEqual(comparable(state.entries), whole, `attached after step ${cut}`)
  }
})

test('parity: a window continued from the log equals one read whole', () => {
  const lines = steps.flatMap((s) => s.log)
  for (let cut = 0; cut <= lines.length; cut++) {
    const state = createStreamState()
    const cur = newLogCursor()
    applyLogLines(state, lines.slice(0, cut), cur)
    applyLogLines(state, lines.slice(cut), cur)
    assert.deepEqual(comparable(state.entries), comparable(parseStreamLogWindow(lines).entries), `split at ${cut}`)
  }
})

test('parity: a long diagnostic run folds the same way live and on disk', () => {
  const n = LOG_FOLD_LINES + 5
  const body = Array.from({ length: n }, (_, i) => `trace ${i}`)
  const disk = parseStreamLogWindow(body.map((l) => `[log:debug] ${l}`))
  const live = liveTranscript([out(1, body.join('\n'), { level: 'debug' })])
  assert.deepEqual(comparable(live.entries), comparable(disk.entries))
})
