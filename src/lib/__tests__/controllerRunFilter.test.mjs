// Tests for lib/controllerRunFilter.ts
// Run: node --test src/lib/__tests__/controllerRunFilter.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { filterRuns, filterCounts, isRunRunning } from '../controllerRunFilter.ts'

const runs = [
  { id: 'a', status: 'running', pinned: true },
  { id: 'b', status: 'streaming' },
  { id: 'c', status: 'done' },
  { id: 'd', status: 'failed' },
  { id: 'e', status: 'cancelled', pinned: true },
  { id: 'f', status: 'error' },
  { id: 'g', status: 'done' },
]

const ids = (arr) => arr.map((r) => r.id).sort()

test('all returns every run', () => {
  assert.equal(filterRuns(runs, 'all', new Set()).length, runs.length)
})

test('running returns only running and streaming', () => {
  assert.deepEqual(ids(filterRuns(runs, 'running', new Set())), ['a', 'b'])
})

test('awaiting returns only runs in the pending set', () => {
  assert.deepEqual(ids(filterRuns(runs, 'awaiting', new Set(['c', 'g']))), ['c', 'g'])
})

test('awaiting is empty when pending set is empty', () => {
  assert.equal(filterRuns(runs, 'awaiting', new Set()).length, 0)
})

test('failed returns failed, error, and cancelled', () => {
  assert.deepEqual(ids(filterRuns(runs, 'failed', new Set())), ['d', 'e', 'f'])
})

test('pinned returns only pinned runs', () => {
  assert.deepEqual(ids(filterRuns(runs, 'pinned', new Set())), ['a', 'e'])
})

test('filterCounts counts each category correctly', () => {
  const counts = filterCounts(runs, new Set(['c']))
  assert.equal(counts.running, 2, 'running count')
  assert.equal(counts.awaiting, 1, 'awaiting count')
  assert.equal(counts.failed, 3, 'failed count')
  assert.equal(counts.pinned, 2, 'pinned count')
})

test('filterCounts with empty runs', () => {
  const counts = filterCounts([], new Set())
  assert.equal(counts.running, 0)
  assert.equal(counts.awaiting, 0)
  assert.equal(counts.failed, 0)
  assert.equal(counts.pinned, 0)
})

test('filterRuns does not mutate the input array', () => {
  const input = [...runs]
  filterRuns(runs, 'all', new Set())
  assert.equal(input.length, runs.length)
})

test("isRunRunning follows the Host's run registry when it reports `live`", () => {
  assert.equal(isRunRunning({ status: 'running', live: false }), false)
  assert.equal(isRunRunning({ status: 'done', live: true }), true)
  assert.equal(isRunRunning({ status: 'running' }), true)
  const runs = [
    { id: 'a', status: 'running', live: true },
    { id: 'b', status: 'running', live: false },
    { id: 'c', status: 'fetched', live: false },
  ]
  assert.deepEqual(filterRuns(runs, 'running', new Set()).map((r) => r.id), ['a'])
  assert.equal(filterCounts(runs, new Set()).running, 1)
})
