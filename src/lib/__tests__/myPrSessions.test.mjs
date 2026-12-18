// Unit tests for lib/myPrSessions.ts (My PRs rows tied to their session).
// Run: node --test src/lib/__tests__/myPrSessions.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  groupMyPrSessions,
  myPrAction,
  needsFix,
  reviewStatusOf,
  rowReviewers,
  sessionGroupOf,
} from '../myPrSessions.ts'

function item(patch = {}) {
  return {
    key: 'acme/web#1', owner: 'acme', repo: 'web', number: 1, title: 'Fix login',
    html_url: 'https://github.com/acme/web/pull/1', draft: false, created_at: null,
    updated_at: '2026-12-01T00:00:00Z', account_label: 'work', project_name: null,
    group: 'waiting', review_decision: null, ci_state: null, conflict: false,
    reviewers: [], threads: [], unresolved_count: 0, bot_comment_count: 0, last_activity: null,
    ...patch,
  }
}

const reviewer = (login, state, is_bot = false) => ({
  login, kind: 'user', avatar_url: null, is_bot, state, submitted_at: null,
})
const session = (status = 'done') => ({
  run_id: 'r1', project_id: 'p1', status, source: 'created', title: null, at: '2026-12-01T00:00:00Z',
})

test('the review status comes from the Host, else from the reviewers', () => {
  assert.equal(reviewStatusOf(item({ review_state: 'approved' })), 'approved')
  assert.equal(reviewStatusOf(item({ reviewers: [reviewer('ann', 'pending')] })), 'waiting')
  assert.equal(reviewStatusOf(item({ reviewers: [reviewer('bot', 'changes_requested', true)] })), 'waiting')
  assert.equal(reviewStatusOf(item({ reviewers: [reviewer('ann', 'commented')] })), 'commented')
  assert.equal(reviewStatusOf(item({ unresolved_count: 1 })), 'commented')
  assert.equal(reviewStatusOf(item({ reviewers: [reviewer('ann', 'approved_stale')] })), 'approved')
  assert.equal(
    reviewStatusOf(item({ reviewers: [reviewer('ann', 'approved'), reviewer('bob', 'changes_requested')] })),
    'changes_requested',
  )
})

test('feedback to fix: changes requested or open threads', () => {
  assert.equal(needsFix(item({ review_state: 'changes_requested' })), true)
  assert.equal(needsFix(item({ review_state: 'commented', unresolved_count: 2 })), true)
  assert.equal(needsFix(item({ review_state: 'commented' })), false)
  assert.equal(needsFix(item({ review_state: 'approved' })), false)
})

test('the row action follows the linked session', () => {
  const fix = { review_state: 'changes_requested' }
  // Running wins: open it, even with feedback.
  assert.equal(myPrAction(item({ ...fix, session: session('done') }), 'running'), 'run')
  // Feedback, session not running → address it (resume)…
  assert.equal(myPrAction(item({ ...fix, session: session('done') }), 'done'), 'fix')
  assert.equal(myPrAction(item({ ...fix, session: session('failed') }), 'failed'), 'fix')
  // …or start one when none is linked.
  assert.equal(myPrAction(item(fix), null), 'fix')
  // Nothing to do.
  assert.equal(myPrAction(item({ review_state: 'approved', session: session() }), 'done'), 'view')
  assert.equal(myPrAction(item({ review_state: 'waiting' }), null), 'none')
  // A status without a linked session means nothing.
  assert.equal(myPrAction(item({ review_state: 'waiting' }), 'running'), 'none')
})

test('two groups: needs you, then waiting', () => {
  assert.equal(sessionGroupOf(item({ review_state: 'changes_requested' })), 'attention')
  assert.equal(sessionGroupOf(item({ review_state: 'commented', unresolved_count: 1 })), 'attention')
  assert.equal(sessionGroupOf(item({ review_state: 'commented' })), 'waiting')
  assert.equal(sessionGroupOf(item({ review_state: 'approved' })), 'waiting')

  const items = [
    item({ key: 'a', number: 1, review_state: 'approved' }),
    item({ key: 'b', number: 2, review_state: 'changes_requested', title: 'Rename' }),
    item({ key: 'c', number: 3, review_state: 'waiting', draft: true }),
  ]
  const keys = (groups) => groups.map(g => [g.group, g.items.map(i => i.key)])
  assert.deepEqual(keys(groupMyPrSessions(items)), [['attention', ['b']], ['waiting', ['a', 'c']]])
  assert.deepEqual(keys(groupMyPrSessions(items, { showDrafts: false })), [['attention', ['b']], ['waiting', ['a']]])
  assert.deepEqual(keys(groupMyPrSessions(items, { query: 'renam' })), [['attention', ['b']]])
  assert.deepEqual(keys(groupMyPrSessions(items, { query: 'web #3' })), [['waiting', ['c']]])
  assert.deepEqual(groupMyPrSessions(items, { query: 'nothing' }), [])
})

test('row reviewers hide bots unless asked, capped with +N', () => {
  const i = item({ reviewers: [reviewer('a', 'approved'), reviewer('ci', 'commented', true), reviewer('b', 'pending'), reviewer('c', 'pending'), reviewer('d', 'pending')] })
  const r = rowReviewers(i, false)
  assert.deepEqual(r.shown.map(x => x.login), ['a', 'b', 'c'])
  assert.equal(r.more, 1)
  assert.equal(rowReviewers(i, true).more, 2)
})
