// Run: node --test src/lib/__tests__/scrollJumpGuard.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { isUnexplainedJump, canHold, INPUT_GRACE_MS } from '../scrollJumpGuard.ts'

const base = { from: 6611, to: 0, msSinceInput: 10_000, allowed: false, following: false }

test('a drop to the top with no input is a jump', () => {
  assert.equal(isUnexplainedJump(base), true)
})

test('recent input means the reader moved it', () => {
  assert.equal(isUnexplainedJump({ ...base, msSinceInput: 200 }), false)
  assert.equal(isUnexplainedJump({ ...base, msSinceInput: INPUT_GRACE_MS + 1 }), true)
})

test('an allowed programmatic move is not a jump', () => {
  assert.equal(isUnexplainedJump({ ...base, allowed: true }), false)
})

test('following is left to follow mode', () => {
  assert.equal(isUnexplainedJump({ ...base, following: true }), false)
})

test('small drops and drops that stop mid-way are not jumps', () => {
  assert.equal(isUnexplainedJump({ ...base, from: 700 }), false)
  assert.equal(isUnexplainedJump({ ...base, to: 1500 }), false)
})

test('canHold: the content must reach the position again', () => {
  assert.equal(canHold(6611, 7337, 726), true)
  assert.equal(canHold(6611, 726, 726), false)
  assert.equal(canHold(6612, 7337, 726), true) // 1px rounding tolerance
})
