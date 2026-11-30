// Unit tests for lib/toastTiming.ts (toast durations + pause on hover).
// Run: node --test src/lib/__tests__/toastTiming.test.mjs
import { test, mock } from 'node:test'
import assert from 'node:assert/strict'
import {
  TOAST_BASE_MS,
  TOAST_MAX_MS,
  TOAST_PER_CHAR_MS,
  pausableTimeout,
  toastDuration,
} from '../toastTiming.ts'

test('duration grows with message length', () => {
  assert.equal(toastDuration('', 'success'), TOAST_BASE_MS)
  assert.equal(toastDuration('Saved', 'info'), TOAST_BASE_MS + 5 * TOAST_PER_CHAR_MS)
  assert.ok(toastDuration('x'.repeat(60), 'info') > toastDuration('x'.repeat(10), 'info'))
})

test('duration is capped for long messages', () => {
  assert.equal(toastDuration('x'.repeat(10_000), 'success'), TOAST_MAX_MS)
})

test('errors persist until dismissed', () => {
  assert.equal(toastDuration('boom', 'error'), 0)
  assert.equal(toastDuration('boom', 'error', 4000), 0)
})

test('an explicit duration is a floor, and <= 0 means sticky', () => {
  assert.equal(toastDuration('hi', 'info', 9000), 9000)
  assert.equal(toastDuration('x'.repeat(100), 'info', 5000), TOAST_BASE_MS + 100 * TOAST_PER_CHAR_MS)
  assert.equal(toastDuration('hi', 'info', 0), 0)
})

function withTimers(fn) {
  return () => {
    mock.timers.enable({ apis: ['setTimeout', 'Date'] })
    try {
      fn()
    } finally {
      mock.timers.reset()
    }
  }
}

test('pausableTimeout fires after its delay', withTimers(() => {
  let fired = 0
  pausableTimeout(() => fired++, 1000)
  mock.timers.tick(999)
  assert.equal(fired, 0)
  mock.timers.tick(1)
  assert.equal(fired, 1)
}))

test('pause keeps the remaining time; resume continues from it', withTimers(() => {
  let fired = 0
  const t = pausableTimeout(() => fired++, 1000)
  mock.timers.tick(600)
  t.pause()
  mock.timers.tick(10_000)
  assert.equal(fired, 0)
  t.resume()
  mock.timers.tick(399)
  assert.equal(fired, 0)
  mock.timers.tick(1)
  assert.equal(fired, 1)
}))

test('double pause / resume are harmless and clear cancels', withTimers(() => {
  let fired = 0
  const t = pausableTimeout(() => fired++, 1000)
  t.pause()
  t.pause()
  t.resume()
  t.resume()
  mock.timers.tick(1000)
  assert.equal(fired, 1)
  t.resume()
  mock.timers.tick(5000)
  assert.equal(fired, 1)

  const c = pausableTimeout(() => fired++, 1000)
  c.clear()
  c.resume()
  mock.timers.tick(5000)
  assert.equal(fired, 1)
}))
