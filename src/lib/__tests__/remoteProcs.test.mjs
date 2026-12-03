// Unit tests for lib/remoteProcs.ts (Controller processes screen helpers).
// Run: node --test src/lib/__tests__/remoteProcs.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  filterEntries,
  formatCpu,
  formatRss,
  procErrorKind,
  sortByCpu,
  sortByRss,
  strayCount,
  strayIds,
  strayRss,
  tabCounts,
  totalCpu,
  totalRss,
} from '../remoteProcs.ts'

/** Minimal RemoteProcEntry factory. */
const entry = (id, state, cpu = 0, rss_kb = 0) => ({
  id,
  label: id,
  uptime_secs: 60,
  state,
  kind: 'run',
  cpu,
  rss_kb,
  created_at: '2026-01-01T00:00:00Z',
  processes: [],
})

test('filterEntries returns only matching state', () => {
  const es = [
    entry('a', 'active'),
    entry('b', 'leftover'),
    entry('c', 'orphan'),
    entry('d', 'active'),
  ]
  assert.deepEqual(filterEntries(es, 'active').map((e) => e.id), ['a', 'd'])
  assert.deepEqual(filterEntries(es, 'leftover').map((e) => e.id), ['b'])
  assert.deepEqual(filterEntries(es, 'orphan').map((e) => e.id), ['c'])
})

test('sortByRss orders heaviest first', () => {
  const es = [entry('a', 'active', 0, 100), entry('b', 'active', 0, 500), entry('c', 'active', 0, 200)]
  const ids = sortByRss(es).map((e) => e.id)
  assert.deepEqual(ids, ['b', 'c', 'a'])
})

test('sortByCpu orders busiest first', () => {
  const es = [entry('a', 'active', 10), entry('b', 'active', 50), entry('c', 'active', 25)]
  const ids = sortByCpu(es).map((e) => e.id)
  assert.deepEqual(ids, ['b', 'c', 'a'])
})

test('totalCpu sums cpu across all entries', () => {
  const es = [entry('a', 'active', 10), entry('b', 'active', 5.5)]
  assert.equal(totalCpu(es), 15.5)
})

test('totalRss sums rss_kb across all entries', () => {
  const es = [entry('a', 'active', 0, 1000), entry('b', 'leftover', 0, 2000)]
  assert.equal(totalRss(es), 3000)
})

test('strayRss sums only non-active entries', () => {
  const es = [entry('a', 'active', 0, 1000), entry('b', 'leftover', 0, 500), entry('c', 'orphan', 0, 300)]
  assert.equal(strayRss(es), 800)
})

test('strayCount counts non-active entries', () => {
  const es = [entry('a', 'active'), entry('b', 'leftover'), entry('c', 'orphan')]
  assert.equal(strayCount(es), 2)
})

test('tabCounts returns correct per-tab counts', () => {
  const es = [
    entry('a', 'active'),
    entry('b', 'active'),
    entry('c', 'leftover'),
    entry('d', 'orphan'),
  ]
  const counts = tabCounts(es)
  assert.equal(counts.active, 2)
  assert.equal(counts.leftover, 1)
  assert.equal(counts.orphan, 1)
})

test('tabCounts returns zeros for empty list', () => {
  const counts = tabCounts([])
  assert.equal(counts.active, 0)
  assert.equal(counts.leftover, 0)
  assert.equal(counts.orphan, 0)
})

test('formatRss returns 0 KB for zero', () => {
  assert.equal(formatRss(0), '0 KB')
})

test('formatRss formats MB correctly', () => {
  // 2048 KB = 2 MB; formatRss uses toFixed(1) below 10 MB.
  assert.equal(formatRss(2048), '2.0 MB')
})

test('formatCpu returns 0% for zero', () => {
  assert.equal(formatCpu(0), '0%')
})

test('formatCpu uses one decimal below 10%', () => {
  assert.equal(formatCpu(5.5), '5.5%')
})

test('formatCpu rounds at 10% and above', () => {
  assert.equal(formatCpu(37.6), '38%')
})

test('sortByRss does not mutate the original array', () => {
  const es = [entry('a', 'active', 0, 100), entry('b', 'active', 0, 500)]
  const orig = [...es]
  sortByRss(es)
  assert.deepEqual(es.map((e) => e.id), orig.map((e) => e.id))
})

test('sortByCpu does not mutate the original array', () => {
  const es = [entry('a', 'active', 10), entry('b', 'active', 50)]
  const orig = [...es]
  sortByCpu(es)
  assert.deepEqual(es.map((e) => e.id), orig.map((e) => e.id))
})

test('strayIds lists leftover and orphan entries only', () => {
  const es = [entry('a', 'active'), entry('b', 'leftover'), entry('c', 'orphan'), entry('d', 'weird')]
  assert.deepEqual(strayIds(es), ['b', 'c'])
})

test('procErrorKind words refused acks', () => {
  assert.equal(procErrorKind('not_found'), 'gone')
  assert.equal(procErrorKind('not_allowed'), 'unsupported')
  assert.equal(procErrorKind('unavailable'), 'unsupported')
  assert.equal(procErrorKind('host_ack_timeout'), 'offline')
  assert.equal(procErrorKind('connection_lost'), 'offline')
  assert.equal(procErrorKind('rate_limited'), 'failed')
  assert.equal(procErrorKind(undefined), 'failed')
})
