// Unit tests for lib/liveRunsPrune.ts: when a run's light live state is let
// go, and what is remembered of it so it never reads as running again.
// Run: node --test src/lib/__tests__/liveRunsPrune.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { pruneDecision, TerminalMemo, initialStatus } = await import('../liveRunsPrune.ts')

const KEEP = 60_000
const settled = (over = {}) => ({ status: 'done', notifyDone: false, pending: 0, active: false, viewers: 0, ...over })

test('a finished, seen run nothing shows is marked, then let go after the grace', () => {
  assert.equal(pruneDecision(settled(), 1000, KEEP), 'mark')
  assert.equal(pruneDecision(settled({ settledAt: 1000 }), 1000 + KEEP - 1, KEEP), 'keep')
  assert.equal(pruneDecision(settled({ settledAt: 1000 }), 1000 + KEEP, KEEP), 'prune')
  assert.equal(pruneDecision(settled({ status: 'failed', settledAt: 0 }), KEEP, KEEP), 'prune')
  assert.equal(pruneDecision(settled({ status: 'cancelled', settledAt: 0 }), KEEP, KEEP), 'prune')
})

test('anything still needing it keeps it', () => {
  const old = { settledAt: 0 }
  const now = 10 * KEEP
  assert.equal(pruneDecision(settled({ ...old, status: 'running' }), now, KEEP), 'keep')
  assert.equal(pruneDecision(settled({ ...old, status: 'unknown' }), now, KEEP), 'keep')
  assert.equal(pruneDecision(settled({ ...old, notifyDone: true }), now, KEEP), 'keep', 'unread')
  assert.equal(pruneDecision(settled({ ...old, pending: 1 }), now, KEEP), 'keep', 'a prompt waits')
  assert.equal(pruneDecision(settled({ ...old, viewers: 1 }), now, KEEP), 'keep', 'shown')
  assert.equal(pruneDecision(settled({ ...old, active: true }), now, KEEP), 'keep', 'reported live')
})

test('a pruned worker looked up again reads as finished, not running', () => {
  const memo = new TerminalMemo()
  memo.remember('worker', 'done')
  assert.equal(memo.get('worker'), 'done')
  // Its light state is created again (the panel's spawn-time row says
  // running): it starts as what is known — finished — not as running.
  assert.equal(initialStatus({ active: false, remembered: memo.get('worker'), rowStatus: 'running' }), 'done')
  // Not known at all, and not reported live: not counted as running either.
  assert.equal(initialStatus({ active: false, rowStatus: 'running' }), 'unknown')
  assert.equal(initialStatus({ active: false }), 'unknown')
  assert.equal(initialStatus({ active: false, rowStatus: 'failed' }), 'failed')
  // Reported live: running.
  assert.equal(initialStatus({ active: true, remembered: 'done' }), 'running')
  // Live again: forgotten.
  memo.forget('worker')
  assert.equal(memo.get('worker'), undefined)
})

test('the memo keeps only final statuses, the newest `limit` of them', () => {
  const memo = new TerminalMemo(3)
  memo.remember('a', 'running')
  assert.equal(memo.get('a'), undefined)
  for (const id of ['a', 'b', 'c', 'd']) memo.remember(id, 'done')
  assert.equal(memo.size, 3)
  assert.equal(memo.get('a'), undefined, 'oldest dropped')
  // Remembering again makes it the newest.
  memo.remember('b', 'failed')
  memo.remember('e', 'done')
  assert.equal(memo.get('b'), 'failed')
  assert.equal(memo.get('c'), undefined)
})
