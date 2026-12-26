// Unit tests for src/controller/reconnectPolicy.ts (liveness watchdog, backoff
// jitter, wrong_run detection).
// Run: node --test src/lib/__tests__/controllerReconnectPolicy.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { jitteredDelay, livenessVerdict, wrongRunOf } from '../../controller/reconnectPolicy.ts'

const cfg = { lateTickMs: 22_500, echoTimeoutMs: 35_000 }
const T = 1_000_000

test('on-time ticks with an answered keepalive are fine', () => {
  assert.equal(livenessVerdict({ now: T + 15_000, lastTickAt: T, probeSentAt: null, hidden: false }, cfg), 'ok')
})

test('a throttled tick (hidden tab, ~1/min) is late, never dead', () => {
  // The probe is 60 s old, but the timer itself slept that long.
  assert.equal(livenessVerdict({ now: T + 60_000, lastTickAt: T, probeSentAt: T, hidden: true }, cfg), 'late')
  assert.equal(livenessVerdict({ now: T + 60_000, lastTickAt: T, probeSentAt: T, hidden: false }, cfg), 'late')
})

test('an unanswered keepalive past the timeout while ticking on time is dead', () => {
  assert.equal(livenessVerdict({ now: T + 45_000, lastTickAt: T + 30_000, probeSentAt: T, hidden: false }, cfg), 'dead')
  assert.equal(livenessVerdict({ now: T + 30_000, lastTickAt: T + 15_000, probeSentAt: T, hidden: false }, cfg), 'ok')
})

test('a hidden page never declares the socket dead', () => {
  assert.equal(livenessVerdict({ now: T + 45_000, lastTickAt: T + 30_000, probeSentAt: T, hidden: true }, cfg), 'ok')
})

test('the first tick is never late', () => {
  assert.equal(livenessVerdict({ now: T, lastTickAt: 0, probeSentAt: null, hidden: false }, cfg), 'ok')
})

test('jitter stays within ±20%', () => {
  assert.equal(jitteredDelay(1000, 0), 800)
  assert.equal(jitteredDelay(1000, 0.5), 1000)
  assert.ok(jitteredDelay(1000, 0.999999) <= 1200)
  for (let i = 0; i < 200; i++) {
    const d = jitteredDelay(5000)
    assert.ok(d >= 4000 && d <= 6000, String(d))
  }
})

test('wrong_run from a notice or a refused ack', () => {
  assert.equal(wrongRunOf({ kind: 'notice', run_id: 'r1', text: 'command rejected: wrong_run' }), 'r1')
  assert.equal(wrongRunOf({ kind: 'command_ack', run_id: 'r2', accepted: false, reason: 'wrong_run' }), 'r2')
  assert.equal(wrongRunOf({ kind: 'notice', run_id: null, text: 'command rejected: wrong_run' }), null)
  assert.equal(wrongRunOf({ kind: 'notice', run_id: 'r1', text: 'command rejected: rate_limited' }), null)
  assert.equal(wrongRunOf({ kind: 'command_ack', run_id: 'r2', accepted: true, reason: 'wrong_run' }), null)
  assert.equal(wrongRunOf({ kind: 'command_ack', run_id: 'r2', accepted: false, reason: 'busy' }), null)
})
