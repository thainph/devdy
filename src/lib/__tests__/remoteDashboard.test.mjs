// Unit tests for lib/remoteDashboard.ts (Remote Controller first tab).
// Run: node --test src/lib/__tests__/remoteDashboard.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { ASK_DETAIL_MAX, askOf, homeSections, isRunning, listedRunStatus, listedRunTitle, prNeedsReview } from '../remoteDashboard.ts'

const run = (id, extra = {}) => ({ id, status: 'running', created_at: '2026-12-03 10:00:00', ...extra })
const done = (id, finished, extra = {}) =>
  run(id, { status: 'done', finished_at: finished, seen_at: null, ...extra })
const ask = (runId, tool = 'Bash', input = { command: 'ls' }) => ({
  run_id: runId,
  request_id: `${runId}-req`,
  tool_name: tool,
  tool_input: input,
})

test('isRunning (older Host, no live flag): only `running`, never a fetched run that never started', () => {
  assert.equal(isRunning({ status: 'running' }), true)
  assert.equal(isRunning({ status: 'fetched' }), false)
  assert.equal(isRunning({ status: 'done' }), false)
})

test("isRunning follows the Host's run registry when it reports `live`", () => {
  // A row left `running` in the DB with no live sidecar: nothing to show.
  assert.equal(isRunning({ status: 'running', live: false }), false)
  assert.equal(isRunning({ status: 'fetched', live: false }), false)
  assert.equal(isRunning({ status: 'running', live: true }), true)
  // A conductor between turns while its workers run (desktop Dashboard lists it).
  assert.equal(isRunning({ status: 'done', live: true }), true)
})

test('listedRunStatus: a leftover running row is not shown as running in its own view', () => {
  assert.equal(listedRunStatus({ status: 'running', live: false }), 'cancelled')
  assert.equal(listedRunStatus({ status: 'running', live: true }), 'running')
  assert.equal(listedRunStatus({ status: 'running' }), 'running')
  assert.equal(listedRunStatus({ status: 'fetched', live: false }), 'fetched')
  assert.equal(listedRunStatus({ status: 'done', live: true }), 'done')
})

test('homeSections: never-started and leftover runs stay out of Running', () => {
  const runs = [
    run('live', { live: true }),
    run('stale', { live: false }),
    run('prep', { status: 'fetched', live: false, created_at: '2026-11-01 09:00:00' }),
    run('legacy-prep', { status: 'fetched', created_at: '2026-11-02 09:00:00' }),
  ]
  const { running, unread } = homeSections(runs, [], {}, true)
  assert.deepEqual(running.map((r) => r.runId), ['live'])
  // Never finished either, so not Unread.
  assert.deepEqual(unread.map((r) => r.id), [])
})

test('homeSections: asking runs lead Running in prompt order, then the longest running', () => {
  const runs = [
    run('new', { created_at: '2026-12-03 10:00:00' }),
    run('old', { created_at: '2026-12-03 08:00:00' }),
    run('prep', { status: 'fetched', created_at: '2026-12-03 09:00:00' }),
    run('asks2'),
    run('asks1'),
    done('fin', '2026-12-03 09:00:00'),
  ]
  const { running } = homeSections(runs, [ask('asks1'), ask('asks2')], {}, true)
  assert.deepEqual(
    running.map((r) => r.runId),
    ['asks1', 'asks2', 'old', 'new'],
  )
  assert.equal(running[0].ask.kind, 'permission')
  assert.equal(running[2].ask, null)
})

test('homeSections: one row per asking run (its head prompt only)', () => {
  const reqs = [ask('a'), { ...ask('a', 'Edit', { file_path: '/x' }), request_id: 'a-2' }]
  const { running } = homeSections([run('a')], reqs, {}, true)
  assert.equal(running.length, 1)
  assert.equal(running[0].ask.tool, 'Bash')
})

test('homeSections: a worker asking shows under its conductor and opens the worker', () => {
  const { running } = homeSections([run('cond')], [ask('w1')], { w1: 'cond' }, true)
  assert.equal(running.length, 2)
  assert.equal(running[0].runId, 'w1')
  assert.equal(running[0].run.id, 'cond')
  assert.equal(running[0].workerOf, 'cond')
  assert.equal(running[1].runId, 'cond')
  assert.equal(running[1].workerOf, null)
})

test('homeSections: a prompt for an unknown run still gets a row', () => {
  const { running } = homeSections([], [ask('ghost')], {}, true)
  assert.equal(running.length, 1)
  assert.equal(running[0].run, null)
})

test('homeSections: Unread = finished after last seen, not running, newest finish first', () => {
  const runs = [
    done('older', '2026-12-03 08:00:00'),
    done('newer', '2026-12-03 09:00:00'),
    done('seen', '2026-12-03 09:00:00', { seen_at: '2026-12-03 09:30:00' }),
    done('failed', '2026-12-03 08:30:00', { status: 'failed' }),
    // Running again after an unseen turn: Running only.
    run('again', { finished_at: '2026-12-03 07:00:00', seen_at: null }),
    // Asking with an unseen result: Running only.
    done('asking', '2026-12-03 09:10:00'),
  ]
  const { running, unread } = homeSections(runs, [ask('asking')], {}, true)
  assert.deepEqual(
    unread.map((r) => r.id),
    ['newer', 'failed', 'older'],
  )
  assert.deepEqual(
    running.map((r) => r.runId),
    ['asking', 'again'],
  )
})

test('homeSections: without read state nothing is unread', () => {
  assert.equal(homeSections([done('x', '2026-12-03 08:00:00')], [], {}, false).unread.length, 0)
})

test('askOf: a permission names the tool and its short command', () => {
  assert.deepEqual(askOf(ask('r', 'Bash', { command: 'pnpm  test\n  --grep remote' })), {
    kind: 'permission',
    tool: 'Bash',
    detail: 'pnpm test --grep remote',
  })
  assert.deepEqual(askOf(ask('r', 'Edit', { file_path: 'src/a.ts', old_string: 'x' })).detail, 'src/a.ts')
  assert.deepEqual(askOf(ask('r', 'mcp__x__y', null)), { kind: 'permission', tool: 'mcp__x__y', detail: '' })
  const long = askOf(ask('r', 'Bash', { command: 'x'.repeat(200) })).detail
  assert.equal(long.length, ASK_DETAIL_MAX)
  assert.ok(long.endsWith('…'))
})

test('askOf: a question carries its first question text', () => {
  const q = askOf(ask('r', 'AskUserQuestion', { questions: [{ question: 'Which env?' }, { question: 'b' }] }))
  assert.deepEqual(q, { kind: 'question', text: 'Which env?' })
  assert.deepEqual(askOf(ask('r', 'AskUserQuestion', {})), { kind: 'question', text: '' })
})

test('prNeedsReview: mapped, never reviewed or new commits since', () => {
  const pr = (o) => ({ mapped: true, existing_run_id: null, updated_since_review: false, ...o })
  assert.equal(prNeedsReview(pr({})), true)
  assert.equal(prNeedsReview(pr({ existing_run_id: 'r' })), false)
  assert.equal(prNeedsReview(pr({ existing_run_id: 'r', updated_since_review: true })), true)
  assert.equal(prNeedsReview(pr({ mapped: false })), false)
})

test('listedRunTitle: the title, else PR #n / Issue #n like the desktop Dashboard', () => {
  assert.equal(listedRunTitle({ title: '  Fix login  ', type: 'review_pr', ref_number: 12 }), 'Fix login')
  assert.equal(listedRunTitle({ title: null, type: 'review_pr', ref_number: 12 }), 'PR #12')
  assert.equal(listedRunTitle({ title: '', type: 'analyze_issue', ref_number: 7 }), 'Issue #7')
  // No number, or a plain session: the caller's "untitled" fallback.
  assert.equal(listedRunTitle({ title: null, type: 'review_pr' }), null)
  assert.equal(listedRunTitle({ title: null, type: 'session', ref_number: 3 }), null)
})
