import { test } from 'node:test'
import assert from 'node:assert/strict'
import { gapBackfillRun, planReauth } from '../controllerResync.ts'

test('first auth after scanning a link lands on the link run', () => {
  assert.deepEqual(planReauth({ activeRunId: null, linkRunId: 'L', landOnLinkRun: true }), {
    show: 'L',
    reopen: null,
  })
})

test('auth with the browser showing (token reopen / back to list) opens nothing', () => {
  assert.deepEqual(planReauth({ activeRunId: null, linkRunId: 'L', landOnLinkRun: false }), {
    show: null,
    reopen: null,
  })
})

test('re-auth while viewing the link run relies on the gate replay', () => {
  assert.deepEqual(planReauth({ activeRunId: 'L', linkRunId: 'L', landOnLinkRun: false }), {
    show: null,
    reopen: null,
  })
})

test('re-auth while viewing another run re-opens it (re-subscribe + history)', () => {
  assert.deepEqual(planReauth({ activeRunId: 'R', linkRunId: 'L', landOnLinkRun: false }), {
    show: null,
    reopen: 'R',
  })
  // landOnLinkRun never steals the screen from a run the user is reading.
  assert.deepEqual(planReauth({ activeRunId: 'R', linkRunId: 'L', landOnLinkRun: true }), {
    show: null,
    reopen: 'R',
  })
})

test('stream gaps backfill the run on screen, else the link run', () => {
  assert.equal(gapBackfillRun('R', 'L'), 'R')
  assert.equal(gapBackfillRun(null, 'L'), 'L')
})
