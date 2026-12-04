// Unit tests for lib/remotePrInbox.ts (Remote Controller PR tab).
// Run: node --test src/lib/__tests__/remotePrInbox.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  botCount,
  filterPrs,
  matchesPrQuery,
  prAction,
  prCounts,
  prFilterOf,
  prNote,
  isReviewActive,
  prReviewState,
  reviewRun,
} from '../remotePrInbox.ts'

function pr(over = {}) {
  return {
    key: 'acme/web#42',
    owner: 'Acme',
    repo: 'web',
    number: 42,
    title: 'Fix login redirect',
    author_login: 'octo',
    author_is_bot: false,
    labels: ['bug'],
    updated_at: '2026-11-10T00:00:00Z',
    mapped: true,
    project_id: 'p1',
    existing_run_id: null,
    existing_run_status: null,
    updated_since_review: false,
    ...over,
  }
}

test('the live run list wins over the inbox snapshot', () => {
  const linked = pr({ existing_run_id: 'r1', existing_run_status: 'running' })
  assert.deepEqual(reviewRun(linked, [{ id: 'r1', status: 'done', live: false }]), { status: 'done', live: false })
  assert.deepEqual(reviewRun(linked, [{ id: 'r2', status: 'done' }]), { status: 'running' })
  assert.equal(reviewRun(pr(), [{ id: 'r1', status: 'done' }]), null)
})

const st = (status, live) => (live === undefined ? { status } : { status, live })

test('review state', () => {
  assert.equal(prReviewState(pr({ mapped: false }), null), 'unmapped')
  assert.equal(prReviewState(pr(), null), 'not_reviewed')
  const linked = pr({ existing_run_id: 'r1' })
  assert.equal(prReviewState(linked, st('running')), 'running')
  assert.equal(prReviewState(linked, st('done')), 'reviewed')
  assert.equal(prReviewState({ ...linked, updated_since_review: true }, st('done')), 'updated')
  // A run still going is "running" even with new commits.
  assert.equal(prReviewState({ ...linked, updated_since_review: true }, st('running')), 'running')
})

test('a review run fetched but never started is not being reviewed', () => {
  const linked = pr({ existing_run_id: 'r1' })
  // Older Host (no live flag) and a Host that reports it.
  assert.equal(prReviewState(linked, st('fetched')), 'not_reviewed')
  assert.equal(prReviewState(linked, st('fetched', false)), 'not_reviewed')
  // Even with new commits since: there was no review to redo.
  assert.equal(prReviewState({ ...linked, updated_since_review: true }, st('fetched')), 'not_reviewed')
  // Its session exists: open it (the composer starts it), never "Đang review".
  const state = prReviewState(linked, st('fetched'))
  assert.equal(prAction(state, false, true), 'view')
  assert.equal(prFilterOf(state), 'need')
  assert.equal(prNote(linked, state), null)
})

test("being reviewed follows the Host's run registry when it reports `live`", () => {
  assert.equal(isReviewActive(null), false)
  assert.equal(isReviewActive(st('running')), true)
  assert.equal(isReviewActive(st('fetched')), false)
  // A row left `running` with no live sidecar.
  assert.equal(isReviewActive(st('running', false)), false)
  assert.equal(isReviewActive(st('running', true)), true)
  const linked = pr({ existing_run_id: 'r1' })
  assert.equal(prReviewState(linked, st('running', false)), 'reviewed')
})

test('the AI button per state', () => {
  assert.equal(prAction('unmapped', false), 'none')
  assert.equal(prAction('not_reviewed', false), 'review')
  assert.equal(prAction('not_reviewed', false, true), 'view')
  assert.equal(prAction('running', false), 'view')
  assert.equal(prAction('reviewed', false), 'view')
  assert.equal(prAction('updated', false), 'review_again')
  for (const s of ['unmapped', 'not_reviewed', 'running', 'reviewed', 'updated']) {
    assert.equal(prAction(s, true), 'starting')
  }
})

test('search matches number, repo, title, author and labels', () => {
  const p = pr()
  for (const q of ['', '42', '#42', 'web#42', 'acme/web', 'LOGIN', 'octo', 'bug', 'fix redirect']) {
    assert.ok(matchesPrQuery(p, q), q)
  }
  for (const q of ['43', 'logout', 'fix logout']) {
    assert.ok(!matchesPrQuery(p, q), q)
  }
})

test('filter: bots, project scope, newest first', () => {
  const items = [
    pr({ key: 'a#1', number: 1, updated_at: '2026-11-01T00:00:00Z' }),
    pr({ key: 'a#2', number: 2, updated_at: '2026-11-03T00:00:00Z', author_is_bot: true }),
    pr({ key: 'a#3', number: 3, updated_at: '2026-11-02T00:00:00Z', project_id: 'p2' }),
    pr({ key: 'a#4', number: 4, updated_at: '2026-11-04T00:00:00Z', mapped: false, project_id: null }),
  ]
  const keys = (f) => filterPrs(items, { query: '', hideBots: false, projectId: null, ...f }).map((p) => p.key)
  assert.deepEqual(keys({}), ['a#4', 'a#2', 'a#3', 'a#1'])
  assert.deepEqual(keys({ hideBots: true }), ['a#4', 'a#3', 'a#1'])
  assert.deepEqual(keys({ projectId: 'p1' }), ['a#2', 'a#1'])
  assert.deepEqual(keys({ projectId: 'p1', query: '#1' }), ['a#1'])
  assert.equal(botCount(items), 1)
  // The input is left as it was.
  assert.equal(items[0].key, 'a#1')
})

test('filters: to review (new, updated, unmapped) · running · reviewed', () => {
  assert.equal(prFilterOf('not_reviewed'), 'need')
  assert.equal(prFilterOf('updated'), 'need')
  assert.equal(prFilterOf('unmapped'), 'need')
  assert.equal(prFilterOf('running'), 'running')
  assert.equal(prFilterOf('reviewed'), 'reviewed')
  assert.deepEqual(prCounts(['not_reviewed', 'updated', 'running', 'reviewed', 'reviewed']), {
    need: 2,
    running: 1,
    reviewed: 2,
  })
})

test('row note: the most telling state, then draft', () => {
  assert.equal(prNote(pr({ draft: true }), 'unmapped'), 'unmapped')
  assert.equal(prNote(pr({ draft: true }), 'updated'), 'updated')
  assert.equal(prNote(pr({ draft: true }), 'running'), 'running')
  assert.equal(prNote(pr({ draft: true }), 'not_reviewed'), 'draft')
  assert.equal(prNote(pr(), 'not_reviewed'), null)
  assert.equal(prNote(pr(), 'reviewed'), 'reviewed')
})
