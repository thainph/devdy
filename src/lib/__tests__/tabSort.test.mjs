import { test } from 'node:test'
import assert from 'node:assert/strict'
import { activityRank, sortByActivity } from '../tabSort.ts'

const idle = { running: false, pending: 0 }
const running = { running: true, pending: 0 }
const pending = { running: false, pending: 2 }

test('rank: pending before running before idle', () => {
  assert.equal(activityRank(pending), 0)
  assert.equal(activityRank({ running: true, pending: 1 }), 0)
  assert.equal(activityRank(running), 1)
  assert.equal(activityRank(idle), 2)
  assert.equal(activityRank(null), 2)
})

test('sortByActivity is stable within a rank', () => {
  const state = { a: idle, b: running, c: idle, d: pending, e: running }
  const out = sortByActivity(['a', 'b', 'c', 'd', 'e'], (k) => state[k])
  assert.deepEqual(out, ['d', 'b', 'e', 'a', 'c'])
})

test('sortByActivity leaves an all-idle strip unchanged', () => {
  const out = sortByActivity(['x', 'y', 'z'], () => null)
  assert.deepEqual(out, ['x', 'y', 'z'])
})
