// Unit tests for lib/remoteRowTap.ts (Remote Controller PR / Mention row tap).
// Run: node --test src/lib/__tests__/remoteRowTap.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { isSafeExternalUrl, rowTap } from '../remoteRowTap.ts'

test('rowTap: the row session wins over the GitHub link', () => {
  assert.deepEqual(rowTap({ existing_run_id: 'r1', html_url: 'https://github.com/o/r/pull/1' }), {
    kind: 'open',
    runId: 'r1',
  })
})

test('rowTap: no session opens the item on GitHub', () => {
  assert.deepEqual(rowTap({ existing_run_id: null, html_url: 'https://github.com/o/r/pull/1' }), {
    kind: 'external',
    url: 'https://github.com/o/r/pull/1',
  })
})

test('rowTap: no session and no usable link does nothing (never starts a run)', () => {
  assert.deepEqual(rowTap({ existing_run_id: null, html_url: '' }), { kind: 'none' })
  assert.deepEqual(rowTap({ existing_run_id: null }), { kind: 'none' })
  assert.deepEqual(rowTap({ existing_run_id: null, html_url: 'javascript:alert(1)' }), { kind: 'none' })
  assert.deepEqual(rowTap({ existing_run_id: null, html_url: 'http://github.com/o/r' }), { kind: 'none' })
})

test('isSafeExternalUrl: https only', () => {
  assert.equal(isSafeExternalUrl('https://x'), true)
  assert.equal(isSafeExternalUrl('HTTPS://x'), true)
  assert.equal(isSafeExternalUrl('data:text/html,x'), false)
  assert.equal(isSafeExternalUrl(null), false)
})
