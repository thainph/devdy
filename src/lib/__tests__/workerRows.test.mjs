// Unit tests for lib/remoteDesktop/workerRows.ts and lib/conductorWorkerList.ts
// (the Worker side panel's rows: desktop stores and Remote Control web wire).
// Run: node --test src/lib/__tests__/workerRows.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { sortByActivity } from '../conductorWorkerList.ts'
import { webWorkerItems, workerRunStatus, workerRunTitle, workersFailed } from '../remoteDesktop/workerRows.ts'

const worker = (over = {}) => ({
  id: 'w-1',
  role_label: null,
  title: 'Fix the tests',
  status: 'idle',
  run_status: 'done',
  awaiting_permission: false,
  engine: 'claude',
  model: 'claude-sonnet-4-6',
  last_activity_at: '2026-06-01T09:00:00Z',
  project_id: 'proj-a',
  ...over,
})
const ctx = (over = {}) => ({
  pendingRunIds: new Set(),
  projectName: (id) => ({ 'proj-a': 'demo-app', 'proj-b': 'website' })[id] ?? '',
  conductorProjectId: 'proj-a',
  ...over,
})

test('sortByActivity: newest first, undated ones after in their order', () => {
  const rows = [{ id: 'a', t: NaN }, { id: 'b', t: 10 }, { id: 'c', t: NaN }, { id: 'd', t: 30 }, { id: 'e', t: 10 }]
  assert.deepEqual(sortByActivity(rows, (r) => r.t).map((r) => r.id), ['d', 'b', 'e', 'a', 'c'])
})

test('sortByActivity: running workers first, each group newest first', () => {
  const rows = [
    { id: 'a', t: 50, run: false },
    { id: 'b', t: 10, run: true },
    { id: 'c', t: NaN, run: true },
    { id: 'd', t: 30, run: true },
    { id: 'e', t: 40, run: false },
  ]
  assert.deepEqual(
    sortByActivity(rows, (r) => r.t, (r) => r.run).map((r) => r.id),
    ['d', 'b', 'c', 'a', 'e'],
  )
})

test('webWorkerItems lists running workers before newer idle ones', () => {
  const items = webWorkerItems(
    [
      worker({ id: 'idle-new', last_activity_at: '2026-06-01T10:00:00Z' }),
      worker({ id: 'run-old', status: 'running', last_activity_at: '2026-06-01T08:00:00Z' }),
    ],
    ctx(),
  )
  assert.deepEqual(items.map((w) => w.id), ['run-old', 'idle-new'])
})

test('workerRunTitle puts the role the Host split off back in front', () => {
  assert.equal(workerRunTitle({ role_label: 'tester', title: 'Fix the tests' }), '[tester] Fix the tests')
  assert.equal(workerRunTitle({ role_label: 'tester', title: null }), '[tester]')
  assert.equal(workerRunTitle({ role_label: ' ', title: ' Plain ' }), 'Plain')
  assert.equal(workerRunTitle({ role_label: null, title: null }), null)
})

test('workerRunStatus: live running wins, else the run status', () => {
  assert.equal(workerRunStatus({ status: 'running', run_status: 'done' }), 'running')
  assert.equal(workerRunStatus({ status: 'idle', run_status: 'done' }), 'done')
  assert.equal(workerRunStatus({ status: 'failed', run_status: 'error' }), 'error')
  assert.equal(workerRunStatus({ status: 'cancelled', run_status: '' }), 'cancelled')
})

test('webWorkerItems maps the wire to the shared rows, newest activity first', () => {
  const items = webWorkerItems(
    [
      worker({ id: 'w-old', last_activity_at: '2026-06-01T08:00:00Z' }),
      worker({ id: 'w-new', status: 'running', run_status: 'running', last_activity_at: '2026-06-01T09:59:00Z' }),
      worker({ id: 'w-none', last_activity_at: null }),
      worker({ id: 'w-other', project_id: 'proj-b', last_activity_at: '2026-06-01T09:30:00Z', awaiting_permission: true }),
    ],
    ctx({ pendingRunIds: new Set(['w-old']) }),
  )
  assert.deepEqual(items.map((w) => w.id), ['w-new', 'w-other', 'w-old', 'w-none'])
  const [running, other, old, none] = items
  assert.equal(running.status, 'running')
  assert.equal(running.startedAt, null)
  assert.equal(running.accountLabel, '')
  assert.equal(running.projectName, 'demo-app')
  assert.equal(running.otherProject, false)
  assert.equal(other.otherProject, true)
  assert.equal(other.projectName, 'website')
  assert.equal(other.pending, true)
  assert.equal(old.pending, true, 'a prompt held on this device counts')
  assert.equal(old.status, 'done')
  assert.equal(none.activityAt, null)
})

test('webWorkerItems: no conductor project, nothing is "other"', () => {
  const [w] = webWorkerItems([worker({ project_id: 'proj-b' })], ctx({ conductorProjectId: null }))
  assert.equal(w.otherProject, false)
})

test('workersFailed flags error / failed runs only', () => {
  assert.equal(workersFailed([{ status: 'done' }, { status: 'running' }, { status: 'cancelled' }]), false)
  assert.equal(workersFailed([{ status: 'done' }, { status: 'error' }]), true)
  assert.equal(workersFailed([{ status: 'failed' }]), true)
})
