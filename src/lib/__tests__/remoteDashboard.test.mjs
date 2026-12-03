// Unit tests for lib/remoteDashboard.ts (Remote Controller first-tab dashboard).
// Run: node --test src/lib/__tests__/remoteDashboard.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  CARD_ROWS,
  prNeedsReview,
  projectRisk,
  projectRisks,
  prsWaiting,
  runningSessions,
  slackFetchedAt,
  slackWaiting,
  snapshotMilestones,
  todosNeedingAction,
} from '../remoteDashboard.ts'

const ids = (list) => list.map((x) => x.id ?? x.key ?? x.projectId)

test('runningSessions: running only, waiting-on-prompt first, then longest running', () => {
  const runs = [
    { id: 'new', status: 'running', created_at: '2026-12-03 10:00:00' },
    { id: 'old', status: 'running', created_at: '2026-12-03 08:00:00' },
    { id: 'done', status: 'done', created_at: '2026-12-03 07:00:00' },
    { id: 'prep', status: 'fetched', created_at: '2026-12-03 09:00:00' },
    { id: 'asks', status: 'running', created_at: '2026-12-03 11:00:00' },
  ]
  const r = runningSessions(runs, new Set(['asks']))
  assert.equal(r.total, 4)
  assert.equal(r.top.length, CARD_ROWS)
  assert.deepEqual(ids(r.top), ['asks', 'old', 'prep'])
})

test('slackWaiting: threads with unread messages, longest waiting first', () => {
  const th = (id, new_count, updated_at, fetched_at = null) => ({ id, new_count, updated_at, fetched_at })
  const list = [
    th('read', 0, '2026-12-01T00:00:00Z'),
    th('recent', 2, '2026-12-03T09:00:00Z', '2026-12-03T09:05:00Z'),
    th('waiting', 1, '2026-12-02T09:00:00Z', '2026-12-03T08:00:00Z'),
  ]
  const r = slackWaiting(list)
  assert.equal(r.total, 2)
  assert.deepEqual(ids(r.top), ['waiting', 'recent'])
  assert.equal(slackFetchedAt(list), Date.parse('2026-12-03T09:05:00Z'))
  assert.equal(slackFetchedAt([th('x', 0, '', null)]), null)
})

test('todosNeedingAction: overdue (most late first) then today by time; counts both', () => {
  const td = (id, due_date, over = {}) => ({ id, done: false, due_date, created_at: '2026-11-01T00:00:00Z', ...over })
  const todos = [
    td('later', '2026-12-05'),
    td('today-untimed', '2026-12-03'),
    td('today-9', '2026-12-03', { due_time: '09:00' }),
    td('late-1', '2026-12-02'),
    td('late-5', '2026-11-28'),
    td('done-late', '2026-11-01', { done: true }),
    td('none', null),
  ]
  const r = todosNeedingAction(todos, '2026-12-03')
  assert.equal(r.total, 4)
  assert.equal(r.overdue, 2)
  assert.equal(r.today, 2)
  assert.deepEqual(ids(r.top), ['late-5', 'late-1', 'today-9'])
})

test('prsWaiting: the PR badge rule, updated-since-review first, drafts and bots last', () => {
  const pr = (key, over = {}) => ({
    key,
    author_is_bot: false,
    draft: false,
    updated_at: '2026-12-02T00:00:00Z',
    mapped: true,
    existing_run_id: null,
    updated_since_review: false,
    ...over,
  })
  const items = [
    pr('bot', { author_is_bot: true, updated_at: '2026-11-01T00:00:00Z' }),
    pr('draft', { draft: true, updated_at: '2026-11-02T00:00:00Z' }),
    pr('new'),
    pr('older', { updated_at: '2026-12-01T00:00:00Z' }),
    pr('reviewed', { existing_run_id: 'r1' }),
    pr('updated', { existing_run_id: 'r2', updated_since_review: true }),
    pr('unmapped', { mapped: false }),
  ]
  assert.equal(prNeedsReview(items[4]), false)
  assert.equal(prNeedsReview(items[6]), false)
  const r = prsWaiting(items)
  assert.equal(r.total, 5)
  assert.deepEqual(ids(r.top), ['updated', 'older', 'new'])
})

// ── Radar ───────────────────────────────────────────────────────────────────
const NOW = new Date(2026, 11, 3, 12).getTime()
const issue = (number, over = {}) => ({
  repo: 'r',
  number,
  title: `Issue ${number}`,
  htmlUrl: '',
  updatedAt: new Date(NOW).toISOString(),
  assignees: ['duc'],
  startDate: null,
  deadline: null,
  status: 'In progress',
  statusColor: null,
  state: 'OPEN',
  ...over,
})
const board = (...milestones) => ({ milestones })
const ms = (title, over = {}) => ({ title, dueOn: null, openCount: 1, closedCount: 0, countsKnown: true, issues: [], ...over })

test('projectRisk: an overdue issue is red with the issue and its assignee', () => {
  const r = projectRisk(
    { projectId: 'p', savedAt: 1, board: board(ms('v1', { issues: [issue(88, { deadline: '2026-11-30' })] })) },
    NOW,
  )
  assert.equal(r.level, 'risk')
  assert.equal(r.lateIssues, 1)
  assert.deepEqual(r.reason, { kind: 'issue_overdue', number: 88, title: 'Issue 88', days: 3, assignee: 'duc' })
})

test('projectRisk: an overdue milestone wins over an overdue issue', () => {
  const r = projectRisk(
    {
      projectId: 'p',
      savedAt: 1,
      board: board(ms('v2', { dueOn: '2026-12-01', issues: [issue(1, { deadline: '2026-11-25' })] })),
    },
    NOW,
  )
  assert.equal(r.level, 'risk')
  assert.deepEqual(r.reason, { kind: 'milestone_overdue', title: 'v2', days: 2 })
})

test('projectRisk: due soon is amber; nothing is ok; closed issues do not count', () => {
  const soon = projectRisk(
    { projectId: 'p', savedAt: 1, board: board(ms('v', { issues: [issue(5, { deadline: '2026-12-04' })] })) },
    NOW,
  )
  assert.equal(soon.level, 'attention')
  assert.deepEqual(soon.reason, { kind: 'issue_due_soon', number: 5, title: 'Issue 5', days: 1 })

  const ok = projectRisk(
    {
      projectId: 'p',
      savedAt: 1,
      board: board(ms('v', { issues: [issue(6, { deadline: '2026-12-30' }), issue(7, { deadline: '2026-11-01', state: 'CLOSED' })] })),
    },
    NOW,
  )
  assert.equal(ok.level, 'ok')
  assert.equal(ok.reason, null)
})

test('projectRisk / snapshotMilestones: unreadable boards and partial issues are tolerated', () => {
  assert.deepEqual(snapshotMilestones(null), [])
  assert.deepEqual(snapshotMilestones({ milestones: 'x' }), [])
  const r = projectRisk({ projectId: 'p', savedAt: 1, board: board({ title: 'm', issues: [{ number: 3 }] }) }, NOW)
  assert.ok(['ok', 'attention', 'risk'].includes(r.level))
})

test('projectRisks: red before amber, counts red and ok', () => {
  const snaps = [
    { projectId: 'amber', savedAt: 1, board: board(ms('v', { issues: [issue(1, { deadline: '2026-12-04' })] })) },
    { projectId: 'ok', savedAt: 1, board: board(ms('v', { issues: [issue(2, { deadline: '2026-12-30' })] })) },
    { projectId: 'red', savedAt: 1, board: board(ms('v', { issues: [issue(3, { deadline: '2026-12-01' })] })) },
    { projectId: 'empty', savedAt: 1, board: null },
  ]
  const r = projectRisks(snaps, NOW)
  assert.deepEqual(ids(r.top), ['red', 'amber'])
  assert.equal(r.total, 2)
  assert.equal(r.risk, 1)
  assert.equal(r.ok, 2)
})
