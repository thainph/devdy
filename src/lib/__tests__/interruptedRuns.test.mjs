// Unit tests for lib/interruptedRuns.ts: the recovery dialog's grouping and
// checkbox logic (a conductor carries its workers).
// Run: node --test src/lib/__tests__/interruptedRuns.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'

const { groupInterrupted, defaultSelection, toggleRun, workerLocked, checkState, selectionToSend, summarizeReport } =
  await import('../interruptedRuns.ts')

const run = (run_id, over = {}) => ({
  run_id,
  project_id: 'p1',
  project_name: 'One',
  title: null,
  run_type: 'session',
  ref_number: null,
  engine: 'claude',
  model: null,
  worktree_path: null,
  cwd: '/tmp',
  interrupted_at: null,
  started_at: null,
  resumable: true,
  role: null,
  conductor_run_id: null,
  worker_ids: [],
  git: null,
  ...over,
})

const rows = [
  run('c', { worker_ids: ['w1', 'w2'], role: 'conductor' }),
  run('w1', { conductor_run_id: 'c', role: 'worker' }),
  run('w2', { conductor_run_id: 'c', role: 'worker', resumable: false }),
  run('x', { project_id: 'p2', project_name: 'Two' }),
  run('orphan', { conductor_run_id: 'gone', role: 'worker' }),
]

test('groups by project and nests workers under their interrupted conductor', () => {
  const groups = groupInterrupted(rows)
  assert.deepEqual(groups.map((g) => [g.projectId, g.items.map((i) => i.run.run_id)]), [
    ['p1', ['c', 'orphan']],
    ['p2', ['x']],
  ])
  assert.deepEqual(groups[0].items[0].workers.map((w) => w.run_id), ['w1', 'w2'])
  assert.deepEqual(groups[0].items[1].workers, [])
})

test('starts with every resumable run ticked', () => {
  assert.deepEqual([...defaultSelection(rows)].sort(), ['c', 'orphan', 'w1', 'x'])
})

test('a conductor ticks and unticks its workers, and locks them while ticked', () => {
  let sel = toggleRun(rows, new Set(), 'c', true)
  assert.deepEqual([...sel].sort(), ['c', 'w1', 'w2'])
  assert.equal(workerLocked(rows[1], sel), true)
  // Locked: unticking a worker alone does nothing.
  assert.deepEqual([...toggleRun(rows, sel, 'w1', false)].sort(), ['c', 'w1', 'w2'])
  sel = toggleRun(rows, sel, 'c', false)
  assert.equal(sel.size, 0)
  sel = toggleRun(rows, sel, 'w1', true)
  assert.deepEqual([...sel], ['w1'])
})

test('a conductor box is mixed when only some workers are ticked', () => {
  const item = groupInterrupted(rows)[0].items[0]
  assert.equal(checkState(item, new Set()), false)
  assert.equal(checkState(item, new Set(['w1'])), 'mixed')
  assert.equal(checkState(item, new Set(['c', 'w1', 'w2'])), true)
})

test('sends a ticked conductor alone, else its ticked workers', () => {
  assert.deepEqual(selectionToSend(rows, new Set(['c', 'w1', 'w2', 'x'])), ['c', 'x'])
  assert.deepEqual(selectionToSend(rows, new Set(['w2', 'orphan'])), ['w2', 'orphan'])
  assert.deepEqual(selectionToSend(rows, new Set()), [])
})

test('summarizes a resume report per outcome', () => {
  const s = summarizeReport({
    results: [
      { run_id: 'a', outcome: 'resumed', conductor_run_id: null, error: null },
      { run_id: 'b', outcome: 'resumed', conductor_run_id: 'a', error: null },
      { run_id: 'c', outcome: 'failed', conductor_run_id: null, error: 'x' },
    ],
  })
  assert.equal(s.resumed, 2)
  assert.equal(s.failed, 1)
  assert.equal(s.cap_reached, 0)
})

test('toast messages count what did not resume and keep the first error', async () => {
  const { resumeToastMessages } = await import('../interruptedRuns.ts')
  const m = resumeToastMessages({
    results: [
      { run_id: 'a', outcome: 'resumed', conductor_run_id: null, error: null },
      { run_id: 'b', outcome: 'cap_reached', conductor_run_id: 'a', error: null },
      { run_id: 'c', outcome: 'failed', conductor_run_id: null, error: 'run_active' },
      { run_id: 'd', outcome: 'not_interrupted', conductor_run_id: null, error: null },
    ],
  })
  assert.deepEqual(m, { resumed: 1, notDone: 2, firstError: 'run_active' })
})

test('a wire row maps onto the panel row without paths', async () => {
  const { fromWire } = await import('../interruptedRuns.ts')
  const r = fromWire({ run_id: 'r', project_id: 'p', project_name: 'P', run_type: 'session', engine: 'codex', resumable: true, worktree_name: 'fix-x', git_changed: 2 })
  assert.equal(r.worktree_path, 'fix-x')
  assert.equal(r.cwd, '')
  assert.deepEqual(r.git, { changed: 2, untracked: 0 })
  assert.deepEqual(r.worker_ids, [])
  assert.equal(fromWire({ run_id: 'r', project_id: 'p', project_name: 'P', run_type: 'session', engine: 'claude', resumable: false }).git, null)
})

test('wire parsing keeps valid rows and drops malformed ones', async () => {
  const { parseInterruptedRunWire, parseResumeResult } = await import('../interruptedRuns.ts')
  assert.equal(parseInterruptedRunWire({ run_id: 'r' }), null)
  assert.equal(parseInterruptedRunWire(null), null)
  const w = parseInterruptedRunWire({ run_id: 'r', project_id: 'p', run_type: 'session', engine: 'claude', resumable: true, worker_ids: ['a', 3] })
  assert.deepEqual(w.worker_ids, ['a'])
  assert.equal(w.project_name, '')
  assert.equal(parseResumeResult({ run_id: 'r', outcome: 'exploded' }), null)
  assert.deepEqual(parseResumeResult({ run_id: 'r', outcome: 'failed', error: 'run_active' }), {
    run_id: 'r', outcome: 'failed', conductor_run_id: null, error: 'run_active',
  })
})
