import { test } from 'node:test'
import assert from 'node:assert/strict'
import { webDashboardSessions } from '../remoteDesktop/dashboardSessions.ts'
import { buildTree, layoutTree } from '../runtimeDashboard.ts'

const run = (id, extra = {}) => ({
  id,
  project_id: 'p',
  project_name: 'Proj',
  title: id,
  type: 'session',
  status: 'running',
  engine: 'claude',
  created_at: '2026-01-01T00:00:00Z',
  live: true,
  ...extra,
})
const input = (o) => ({ runs: [], workers: [], pendingByRun: {}, attentionByRun: {}, now: 0, untitled: 'Untitled', ...o })

test('workers nest under their conductor', () => {
  const sessions = webDashboardSessions(
    input({
      runs: [run('cond', { status: 'done', role: 'conductor', worker_count: 3, workers_running: 2 }), run('plain'), run('old', { live: false })],
      workers: [run('w1', { conductor_run_id: 'cond', role: 'worker' }), run('w2', { conductor_run_id: 'cond', role: 'worker' })],
    }),
  )
  assert.deepEqual(sessions.map((s) => [s.id, s.role, s.conductorId]), [
    ['cond', 'conductor', null],
    ['plain', 'session', null],
    ['w1', 'worker', 'cond'],
    ['w2', 'worker', 'cond'],
  ])
  const tree = buildTree(sessions)
  const cond = tree.find((n) => n.session.id === 'cond')
  assert.deepEqual(cond.children.map((c) => c.id).sort(), ['w1', 'w2'])
  // A conductor between turns waits on its workers.
  assert.equal(cond.session.state, 'idle')
  assert.equal(cond.session.now.kind, 'wait')
})

test('a worker asking for permission counts on the pill and opens its parent', () => {
  const sessions = webDashboardSessions(
    input({
      runs: [run('cond', { role: 'conductor', worker_count: 6 })],
      workers: [1, 2, 3, 4, 5, 6].map((n) => run(`w${n}`, { conductor_run_id: 'cond' })),
      pendingByRun: { w3: { tool_name: 'Bash' } },
      attentionByRun: { w5: [{ kind: 'quiet' }] },
    }),
  )
  const w3 = sessions.find((s) => s.id === 'w3')
  assert.equal(w3.state, 'waiting')
  assert.deepEqual(w3.now, { kind: 'permission', tool: 'Bash', detail: '', since: null })
  assert.equal(sessions.find((s) => s.id === 'w5').state, 'quiet')
  const rows = layoutTree(buildTree(sessions), { query: '', filter: null, open: {} })
  assert.equal(rows[0].session.id, 'cond')
  assert.equal(rows[0].childCount, 6)
  assert.equal(rows[0].childAttention, 2)
  // More than four workers, but one needs you: shown open.
  assert.equal(rows[0].open, true)
  assert.equal(rows.length, 7)
  // The hand choice wins.
  assert.equal(layoutTree(buildTree(sessions), { query: '', filter: null, open: { cond: false } }).length, 1)
})

test('an older Host: no workers, the flat list as before', () => {
  const sessions = webDashboardSessions(input({ runs: [run('cond', { worker_count: 2, workers_running: 1 })] }))
  assert.equal(sessions.length, 1)
  assert.equal(sessions[0].role, 'conductor')
  assert.equal(layoutTree(buildTree(sessions), { query: '', filter: null, open: {} })[0].childCount, 0)
})

test('a conductor before its first worker, an orphan worker, a finished worker', () => {
  const sessions = webDashboardSessions(
    input({
      runs: [run('cond', { role: 'conductor' })],
      workers: [run('orphan', { conductor_run_id: 'gone' }), run('ended', { conductor_run_id: 'cond', live: false })],
      pendingByRun: { cond: { tool_name: 'AskUserQuestion' } },
    }),
  )
  assert.deepEqual(sessions.map((s) => s.id), ['cond', 'orphan'])
  assert.equal(sessions[0].role, 'conductor')
  assert.equal(sessions[0].now.kind, 'question')
  // Its conductor is not running: top level, as the desktop shows an orphan.
  assert.deepEqual(buildTree(sessions).map((n) => n.session.id).sort(), ['cond', 'orphan'])
})
