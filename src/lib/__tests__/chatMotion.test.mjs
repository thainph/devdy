// Tests for src/lib/chatMotion.ts (StreamLog motion bookkeeping)
// Run: node --test src/lib/__tests__/chatMotion.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { sweepArrivals, dropGroups, markGroup } from '../chatMotion.ts'

test('sweepArrivals: drops only the arrivals past their keep time', () => {
  const m = new Map([[1, 0], [2, 900], [3, 1400]])
  const next = sweepArrivals(m, 1000, 1000)
  assert.deepEqual([...m.keys()], [2, 3])
  // Key 2 (arrived at 900) is due at 1900.
  assert.equal(next, 900)
})

test('sweepArrivals: a late arrival keeps its own full time', () => {
  const m = new Map([[1, 0]])
  m.set(2, 1450) // arrives just before the first sweep
  assert.equal(sweepArrivals(m, 1500, 1000), 950)
  assert.deepEqual([...m.keys()], [2])
  assert.equal(sweepArrivals(m, 2450, 1000), null)
  assert.equal(m.size, 0)
})

test('sweepArrivals: nothing to sweep returns null', () => {
  assert.equal(sweepArrivals(new Map(), 0, 1000), null)
})

test('markGroup: the first key heads the group, the rest are rows', () => {
  const marks = {}
  const parts = [{ category: 'read', count: 2 }]
  assert.equal(markGroup(marks, [5, 6, 7], parts), 5)
  assert.deepEqual(marks, {
    5: { head: 5, role: 'head', parts },
    6: { head: 5, role: 'row' },
    7: { head: 5, role: 'row' },
  })
})

test('dropGroups: no group over the keys leaves everything alone', () => {
  const marks = {}
  markGroup(marks, [1, 2], [])
  const open = { 1: true }
  assert.equal(dropGroups(marks, open, [8, 9]), undefined)
  assert.deepEqual(Object.keys(marks), ['1', '2'])
  assert.deepEqual(open, { 1: true })
})

test('dropGroups: re-heading a run carries over the open state', () => {
  // A run cut at the window's edge was folded from its first visible entry (3);
  // older history then prepends its start (1, 2).
  const marks = {}
  markGroup(marks, [3, 4], [])
  markGroup(marks, [10, 11], []) // another group, untouched
  const open = { 3: true, 10: false }
  const wasOpen = dropGroups(marks, open, [1, 2, 3, 4])
  assert.equal(wasOpen, true)
  assert.deepEqual(Object.keys(marks), ['10', '11'])
  assert.deepEqual(open, { 10: false })
  markGroup(marks, [1, 2, 3, 4], [])
  assert.equal(marks[3].head, 1)
  assert.equal(marks[3].role, 'row')
})

test('dropGroups: a closed group reports closed', () => {
  const marks = {}
  markGroup(marks, [3, 4], [])
  assert.equal(dropGroups(marks, { 3: false }, [3]), false)
  assert.deepEqual(marks, {})
})
