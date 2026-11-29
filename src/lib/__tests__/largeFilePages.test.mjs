import { test } from 'node:test'
import assert from 'node:assert/strict'
import { missingPageRange } from '../largeFilePages.ts'

test('a jump reads only missing pages in the visible range', () => {
  assert.deepEqual(
    missingPageRange(3200, 3201, () => false),
    { start: 3200, count: 2 },
  )
  assert.deepEqual(
    missingPageRange(3200, 3201, (page) => page === 3200),
    { start: 3201, count: 1 },
  )
  assert.equal(
    missingPageRange(3200, 3201, () => true),
    null,
  )
})

test('groups contiguous missing pages and bounds each read', () => {
  assert.deepEqual(
    missingPageRange(5, 30, (page) => page === 7),
    { start: 5, count: 2 },
  )
  assert.deepEqual(
    missingPageRange(5, 30, () => false),
    { start: 5, count: 8 },
  )
})
