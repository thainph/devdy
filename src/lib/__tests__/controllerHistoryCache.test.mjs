import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  appendPage,
  cacheHostMismatch,
  emptyWindowAt,
  isWindow,
  linesSize,
  planEviction,
  prependPage,
  trimWindow,
  windowFromTail,
} from '../../controller/historyCache.ts'

const page = (start, end, extra = {}) => ({ start, end, has_older: start > 0, log_id: 'L', preamble: null, ...extra })

test('a tail page becomes a one-segment window', () => {
  const w = windowFromTail(page(100, 160, { preamble: 'init' }), ['a', 'b'])
  assert.deepEqual(w, {
    lines: ['a', 'b'],
    segments: [{ start: 100, count: 2 }],
    start: 100,
    end: 160,
    hasOlder: true,
    logId: 'L',
    preamble: 'init',
  })
  assert.ok(isWindow(w))
})

test('older pages prepend only when they end where the window starts', () => {
  const w = windowFromTail(page(100, 160), ['c', 'd'])
  const older = prependPage(w, page(40, 100), ['a', 'b'])
  assert.deepEqual(older.lines, ['a', 'b', 'c', 'd'])
  assert.deepEqual(older.segments, [{ start: 40, count: 2 }, { start: 100, count: 2 }])
  assert.equal(older.start, 40)
  assert.equal(older.hasOlder, true)
  assert.equal(prependPage(older, page(0, 40, { has_older: false }), ['z']).hasOlder, false)
  // Stale (not adjacent) or another log's page is refused.
  assert.equal(prependPage(w, page(40, 90), ['x']), null)
  assert.equal(prependPage(w, page(40, 100, { log_id: 'M' }), ['x']), null)
})

test('a catch-up page appends at the cached end', () => {
  const w = windowFromTail(page(0, 50), ['a'])
  const next = appendPage(w, page(50, 90), ['b', 'c'])
  assert.deepEqual(next.lines, ['a', 'b', 'c'])
  assert.equal(next.end, 90)
  assert.equal(next.start, 0)
  // Nothing new: cursors move, no empty segment.
  const same = appendPage(next, page(90, 90), [])
  assert.equal(same.segments.length, 2)
  assert.equal(appendPage(w, page(60, 90), ['x']), null)
  assert.equal(appendPage(w, page(50, 90, { log_id: 'M' }), ['x']), null)
})

test('a catch-up without cached lines starts from an empty window at the cursor', () => {
  const base = emptyWindowAt(500, 'L')
  assert.equal(base.hasOlder, true)
  const w = appendPage(base, page(500, 700), ['n1', 'n2'])
  assert.deepEqual(w.lines, ['n1', 'n2'])
  assert.equal(w.start, 500)
  assert.ok(isWindow(w))
})

test('trimming drops whole oldest pages and keeps start exact', () => {
  let w = windowFromTail(page(300, 400), ['x'.repeat(50)])
  w = prependPage(w, page(200, 300), ['y'.repeat(50)])
  w = prependPage(w, page(0, 200, { has_older: false }), ['z'.repeat(50), 'z'.repeat(50)])
  assert.equal(w.hasOlder, false)
  const t = trimWindow(w, 110)
  assert.deepEqual(t.segments, [{ start: 200, count: 1 }, { start: 300, count: 1 }])
  assert.equal(t.start, 200)
  assert.equal(t.hasOlder, true)
  assert.equal(t.lines.length, 2)
  // The newest page always survives, even over budget.
  assert.equal(trimWindow(w, 1).lines.length, 1)
  assert.equal(trimWindow(w, 1).start, 300)
  // Fits already: unchanged.
  assert.equal(trimWindow(w, linesSize(w.lines)), w)
})

test('eviction is LRU by run count and total size, sparing the protected run', () => {
  const idx = [
    { runId: 'a', bytes: 10, usedAt: 1 },
    { runId: 'b', bytes: 10, usedAt: 3 },
    { runId: 'c', bytes: 10, usedAt: 2 },
    { runId: 'd', bytes: 10, usedAt: 4 },
  ]
  assert.deepEqual(planEviction(idx, { maxRuns: 2, maxBytes: 1000, maxRunBytes: 1000 }), ['a', 'c'])
  assert.deepEqual(planEviction(idx, { maxRuns: 10, maxBytes: 25, maxRunBytes: 1000 }), ['a', 'c'])
  assert.deepEqual(planEviction(idx, { maxRuns: 3, maxBytes: 1000, maxRunBytes: 1000 }, 'a'), ['c'])
  assert.deepEqual(planEviction(idx, { maxRuns: 10, maxBytes: 1000, maxRunBytes: 1000 }), [])
})

test('malformed cached values are rejected', () => {
  assert.equal(isWindow(null), false)
  assert.equal(isWindow({ lines: ['a'], segments: [], start: 0, end: 1, hasOlder: false, logId: '' }), false)
  assert.equal(isWindow({ lines: [1], segments: [{ start: 0, count: 1 }], start: 0, end: 1, hasOlder: false, logId: '' }), false)
})

test('a cache recorded for another host must be wiped; a fresh or same-host one is kept', () => {
  assert.equal(cacheHostMismatch('fpA', 'fpB'), true)
  assert.equal(cacheHostMismatch('fpA', 'fpA'), false)
  assert.equal(cacheHostMismatch(undefined, 'fpA'), false, 'nothing recorded yet: adopt it')
})
