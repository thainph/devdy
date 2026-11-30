// Unit tests for lib/visibleInterval.ts (polls that sleep while the window is hidden).
// Run: node --test src/lib/__tests__/visibleInterval.test.mjs
import { test, mock } from 'node:test'
import assert from 'node:assert/strict'
import { visibleInterval } from '../visibleInterval.ts'

function fakeSource(hidden = false) {
  const listeners = new Set()
  return {
    hidden,
    isHidden() { return this.hidden },
    onChange(cb) {
      listeners.add(cb)
      return () => listeners.delete(cb)
    },
    set(h) {
      this.hidden = h
      for (const cb of [...listeners]) cb()
    },
    get listenerCount() { return listeners.size },
  }
}

function withTimers(fn) {
  return () => {
    mock.timers.enable({ apis: ['setInterval'] })
    try {
      fn()
    } finally {
      mock.timers.reset()
    }
  }
}

test('ticks while visible and does not call up front', withTimers(() => {
  const src = fakeSource(false)
  let calls = 0
  const stop = visibleInterval(() => calls++, 1000, { source: src })
  assert.equal(calls, 0)
  mock.timers.tick(3000)
  assert.equal(calls, 3)
  stop()
}))

test('pauses while hidden, refreshes once and resumes on visible', withTimers(() => {
  const src = fakeSource(false)
  let calls = 0
  const stop = visibleInterval(() => calls++, 1000, { source: src })
  mock.timers.tick(1000)
  assert.equal(calls, 1)
  src.set(true)
  mock.timers.tick(10_000)
  assert.equal(calls, 1)
  src.set(false)
  assert.equal(calls, 2, 'immediate refresh on becoming visible')
  mock.timers.tick(1000)
  assert.equal(calls, 3)
  stop()
}))

test('starting hidden arms nothing until visible', withTimers(() => {
  const src = fakeSource(true)
  let calls = 0
  const stop = visibleInterval(() => calls++, 500, { source: src })
  mock.timers.tick(5000)
  assert.equal(calls, 0)
  src.set(false)
  assert.equal(calls, 1)
  stop()
}))

test('refreshOnVisible: false skips the catch-up call', withTimers(() => {
  const src = fakeSource(true)
  let calls = 0
  const stop = visibleInterval(() => calls++, 500, { source: src, refreshOnVisible: false })
  src.set(false)
  assert.equal(calls, 0)
  mock.timers.tick(500)
  assert.equal(calls, 1)
  stop()
}))

test('a repeated visible event does not double the interval', withTimers(() => {
  const src = fakeSource(false)
  let calls = 0
  const stop = visibleInterval(() => calls++, 1000, { source: src, refreshOnVisible: false })
  src.set(false)
  src.set(false)
  mock.timers.tick(1000)
  assert.equal(calls, 1)
  stop()
}))

test('stop clears the timer and unsubscribes', withTimers(() => {
  const src = fakeSource(false)
  let calls = 0
  const stop = visibleInterval(() => calls++, 1000, { source: src })
  stop()
  stop()
  assert.equal(src.listenerCount, 0)
  mock.timers.tick(5000)
  src.set(true)
  src.set(false)
  assert.equal(calls, 0)
}))

test('without a visibility source it behaves like setInterval', withTimers(() => {
  let calls = 0
  const stop = visibleInterval(() => calls++, 1000, { source: null })
  mock.timers.tick(2000)
  assert.equal(calls, 2)
  stop()
}))
