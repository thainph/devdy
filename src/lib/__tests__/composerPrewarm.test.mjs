// Unit tests for lib/composerPrewarm.ts (when the composer asks the backend to
// prewarm a finished run's process, and when it lets go of it).
// Run: node --test src/lib/__tests__/composerPrewarm.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { ComposerPrewarm } from '../composerPrewarm.ts'

function harness() {
  let now = 0
  let seq = 0
  const timers = new Map()
  const calls = []
  const env = {
    prewarm: async (runId, mode) => { calls.push(['prewarm', runId, mode]) },
    release: async (runId) => { calls.push(['release', runId]) },
    setTimer: (fn, ms) => { const id = ++seq; timers.set(id, { fn, at: now + ms }); return id },
    clearTimer: (id) => { timers.delete(id) },
  }
  const advance = (ms) => {
    now += ms
    for (const [id, t] of [...timers].sort((a, b) => a[1].at - b[1].at)) {
      if (t.at <= now && timers.has(id)) { timers.delete(id); t.fn() }
    }
  }
  const p = new ComposerPrewarm(env, { debounceMs: 500, clearReleaseMs: 10_000, leaveReleaseMs: 60_000, failureBackoffMs: 30_000, failureBackoffMaxMs: 600_000 })
  return { p, calls, advance, pending: () => timers.size }
}

const draft = (over = {}) => ({ runId: 'r1', hasDraft: true, resumable: true, permissionMode: 'default', ...over })

test('typing in a resumable run asks once, after the debounce', () => {
  const { p, calls, advance } = harness()
  p.update(draft())
  advance(300)
  p.update(draft()) // still typing
  assert.deepEqual(calls, [])
  advance(300)
  assert.deepEqual(calls, [['prewarm', 'r1', 'default']])
  p.update(draft())
  advance(5000)
  assert.equal(calls.length, 1, 'one prewarm per run')
})

test('nothing is asked for a run a send would not resume, or an empty draft', () => {
  const { p, calls, advance } = harness()
  p.update(draft({ resumable: false }))
  p.update(draft({ runId: 'r2', hasDraft: false }))
  p.update(draft({ runId: null }))
  advance(10_000)
  assert.deepEqual(calls, [])
})

test('clearing the draft before the debounce asks nothing', () => {
  const { p, calls, advance, pending } = harness()
  p.update(draft())
  advance(200)
  p.update(draft({ hasDraft: false }))
  advance(20_000)
  assert.deepEqual(calls, [])
  assert.equal(pending(), 0)
})

test('an emptied draft releases after a while, unless typing comes back', () => {
  const { p, calls, advance } = harness()
  p.update(draft())
  advance(500)
  p.update(draft({ hasDraft: false }))
  advance(5000)
  p.update(draft()) // typing again: keep it
  advance(20_000)
  assert.deepEqual(calls, [['prewarm', 'r1', 'default']])
  p.update(draft({ hasDraft: false }))
  advance(10_000)
  assert.deepEqual(calls.at(-1), ['release', 'r1'])
  // Typing after the release asks again.
  p.update(draft())
  advance(500)
  assert.deepEqual(calls.at(-1), ['prewarm', 'r1', 'default'])
})

test('a send hands the process over: never released for it', () => {
  const { p, calls, advance } = harness()
  p.update(draft())
  advance(500)
  p.sent('r1')
  p.update(draft({ hasDraft: false })) // the composer clears after the send
  p.left('r1')
  advance(120_000)
  assert.deepEqual(calls, [['prewarm', 'r1', 'default']])
})

test('leaving the run releases after the leave delay; coming back keeps it', () => {
  const { p, calls, advance } = harness()
  p.update(draft())
  advance(500)
  p.left('r1')
  p.update(draft({ runId: 'r2', hasDraft: false }))
  advance(30_000)
  p.update(draft()) // back on r1 with its draft
  advance(120_000)
  assert.deepEqual(calls, [['prewarm', 'r1', 'default']])
  p.left('r1')
  advance(60_000)
  assert.deepEqual(calls.at(-1), ['release', 'r1'])
})

test('a changed permission mode asks again (the old process would not match)', () => {
  const { p, calls, advance } = harness()
  p.update(draft())
  advance(500)
  p.update(draft({ permissionMode: 'acceptEdits' }))
  advance(500)
  assert.deepEqual(calls, [['prewarm', 'r1', 'default'], ['prewarm', 'r1', 'acceptEdits']])
})

test('switching runs mid-debounce drops the pending ask', () => {
  const { p, calls, advance } = harness()
  p.update(draft())
  advance(200)
  p.update(draft({ runId: 'r2' }))
  advance(500)
  assert.deepEqual(calls, [['prewarm', 'r2', 'default']])
})

test('dispose lets every prewarmed process go at once', () => {
  const { p, calls, advance, pending } = harness()
  p.update(draft())
  advance(500)
  p.update(draft({ runId: 'r2' }))
  advance(500)
  p.update(draft({ runId: 'r3' }))
  p.dispose()
  assert.deepEqual(calls.filter((c) => c[0] === 'release').map((c) => c[1]).sort(), ['r1', 'r2'])
  assert.equal(pending(), 0)
})

test('a failing ask backs off instead of respawning on every typing pause', async () => {
  let fail = true
  let now = 0
  const calls = []
  const timers = []
  const p = new ComposerPrewarm({
    prewarm: async (runId) => { calls.push(runId); if (fail) throw new Error('spawn failed') },
    release: async () => {},
    setTimer: (fn) => { timers.push(fn); return timers.length },
    clearTimer: () => {},
    now: () => now,
  }, { debounceMs: 1, clearReleaseMs: 1, leaveReleaseMs: 1, failureBackoffMs: 1000, failureBackoffMaxMs: 3000 })
  const settle = () => new Promise((r) => setImmediate(r))
  // Type, pause: ask, fail.
  const pause = async () => { p.update(draft()); while (timers.length) timers.shift()(); await settle() }
  await pause()
  assert.deepEqual(calls, ['r1'])
  // Typing pauses within the backoff ask nothing.
  now = 500
  await pause()
  now = 999
  await pause()
  assert.equal(calls.length, 1, 'no respawn inside the backoff')
  // Past it: one more try; it fails again → the wait doubles (2s).
  now = 1000
  await pause()
  assert.equal(calls.length, 2)
  now = 2500
  await pause()
  assert.equal(calls.length, 2, 'doubled backoff')
  now = 3000
  await pause()
  assert.equal(calls.length, 3)
  // Capped (3s, not 4s).
  now = 6000
  await pause()
  assert.equal(calls.length, 4)
  // Another run is unaffected.
  p.update(draft({ runId: 'r2' }))
  while (timers.length) timers.shift()()
  await settle()
  assert.deepEqual(calls.slice(-1), ['r2'])
  // A send resets the run's backoff; a success clears it.
  p.sent('r1')
  fail = false
  await pause()
  assert.equal(calls.filter((c) => c === 'r1').length, 5)
})

test('a failed ask may be retried once its backoff has passed', async () => {
  let fail = true
  let now = 0
  const calls = []
  const timers = []
  const p = new ComposerPrewarm({
    prewarm: async (runId) => { calls.push(runId); if (fail) throw new Error('x') },
    release: async () => {},
    setTimer: (fn) => { timers.push(fn); return timers.length },
    clearTimer: () => {},
    now: () => now,
  }, { debounceMs: 1, clearReleaseMs: 1, leaveReleaseMs: 1, failureBackoffMs: 100, failureBackoffMaxMs: 100 })
  p.update(draft())
  timers.shift()()
  await new Promise((r) => setImmediate(r))
  fail = false
  now = 100
  p.update(draft())
  timers.shift()()
  assert.deepEqual(calls, ['r1', 'r1'])
})
