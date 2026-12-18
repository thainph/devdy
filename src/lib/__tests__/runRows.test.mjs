// Unit tests for lib/remoteDesktop/runRows.ts (the web RunPane's History rail).
// Run: node --test src/lib/__tests__/runRows.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { webProjectRuns, webRunActivityAt, webRunDot, webRunLabel, webRunRow } from '../remoteDesktop/runRows.ts'

const NOW = Date.parse('2026-06-01T10:00:00Z')
// A `t` that shows what was asked for.
const t = (key, params, plural) =>
  params ? `${key}(${Object.values(params).join(',')}${plural != null ? `|${plural}` : ''})` : key

function run(over = {}) {
  return {
    id: 'r1',
    project_id: 'p1',
    title: 'Fix the login redirect',
    type: 'session',
    status: 'done',
    engine: 'claude',
    created_at: '2026-06-01T09:00:00Z',
    updated_at: '2026-06-01T09:58:00Z',
    finished_at: '2026-06-01T09:58:00Z',
    seen_at: null,
    ...over,
  }
}

function ctx(over = {}) {
  return { t, now: NOW, selectedId: null, hasSeenState: true, pendingTool: () => null, ...over }
}

test('label: title, else Session, else Issue / PR #n', () => {
  assert.equal(webRunLabel(run(), t), 'Fix the login redirect')
  assert.equal(webRunLabel(run({ title: '  ' }), t), 'run.labelSession')
  assert.equal(webRunLabel(run({ title: null, type: 'analyze_issue', ref_number: 7 }), t), 'run.labelIssue #7')
  assert.equal(webRunLabel(run({ title: null, type: 'review_pr', ref_number: 42 }), t), 'run.labelPr #42')
})

test('dot follows the Host live flag, then the status', () => {
  assert.equal(webRunDot(run({ status: 'running' })), 'running')
  assert.equal(webRunDot(run({ status: 'running', live: false })), 'cancelled')
  assert.equal(webRunDot(run({ status: 'done', live: true })), 'running')
  assert.equal(webRunDot(run({ status: 'failed' })), 'failed')
  assert.equal(webRunDot(run({ status: 'fetched' })), 'draft')
})

test('activity time: SQLite times read as UTC', () => {
  assert.equal(webRunActivityAt(run({ updated_at: '2026-06-01 09:00:00' })), '2026-06-01T09:00:00Z')
  assert.equal(webRunActivityAt(run({ updated_at: null, finished_at: null })), '2026-06-01T09:00:00Z')
})

test('row: unread unless on screen or running; pending marker', () => {
  const r = run()
  assert.equal(webRunRow(r, ctx()).unread, true)
  assert.equal(webRunRow(r, ctx({ selectedId: 'r1' })).unread, false)
  assert.equal(webRunRow(r, ctx({ hasSeenState: false })).unread, false)
  assert.equal(webRunRow(run({ seen_at: '2026-06-01T09:59:00Z' }), ctx()).unread, false)
  assert.equal(webRunRow(r, ctx({ pendingTool: () => 'Bash' })).pending, 'permission')
  assert.equal(webRunRow(r, ctx({ pendingTool: () => 'AskUserQuestion' })).pending, 'question')
})

test('row: kind tile, ref text, ago wording', () => {
  const pr = webRunRow(run({ type: 'review_pr', ref_number: 42, title: 'Review' }), ctx())
  assert.equal(pr.kind, 'pr')
  assert.equal(pr.refText, '#42')
  const conductor = webRunRow(run({ worker_count: 3 }), ctx())
  assert.equal(conductor.kind, 'conductor')
  assert.equal(conductor.workerCount, 3)
  assert.equal(webRunRow(run(), ctx()).ago, 'dashboard.history.ago.minutes(2|2)')
  assert.equal(webRunRow(run(), ctx()).statusTitle, 'common.status.done')
})

test('row: an unstarted session hides its meta', () => {
  const row = webRunRow(run({ status: 'fetched' }), ctx())
  assert.equal(row.started, false)
  assert.equal(row.accountModelLine, '')
  assert.equal(row.statusTitle, 'common.status.draft')
  const codex = webRunRow(run({ engine: 'codex' }), ctx())
  // No model on the wire: the engine is not shown as one.
  assert.equal(codex.accountModelLine, 'dashboard.engine.codex')
  assert.equal(codex.modelShort, '')
  const opus = webRunRow(run({ model: 'claude-opus-5-5' }), ctx())
  assert.equal(opus.accountModelLine, 'claude-opus-5-5')
  assert.equal(opus.modelShort, 'opus-5-5')
})

test('project runs: one project, pinned first, then latest activity, searched', () => {
  const list = [
    run({ id: 'a', updated_at: '2026-06-01T08:00:00Z' }),
    run({ id: 'b', updated_at: '2026-06-01T09:00:00Z', title: 'Add pagination' }),
    run({ id: 'c', updated_at: '2026-05-01T09:00:00Z', pinned: true }),
    run({ id: 'd', project_id: 'p2' }),
  ]
  assert.deepEqual(webProjectRuns(list, 'p1', '', t).map((r) => r.id), ['c', 'b', 'a'])
  assert.deepEqual(webProjectRuns(list, 'p1', 'pagina', t).map((r) => r.id), ['b'])
  assert.deepEqual(webProjectRuns(list, 'p2', '', t).map((r) => r.id), ['d'])
})

test('webProjectRuns keeps pinned rows in their manual order', () => {
  const run = (id, pinned, pin_order, at) => ({ id, project_id: 'p1', pinned, pin_order, engine: 'claude', status: 'done', type: 'session', title: id, created_at: at, updated_at: at })
  const list = [
    run('new', false, 0, '2026-05-01T00:00:00Z'),
    run('p2', true, 2, '2026-04-01T00:00:00Z'),
    run('p1', true, 1, '2026-01-01T00:00:00Z'),
    run('old', false, 0, '2026-02-01T00:00:00Z'),
  ]
  assert.deepEqual(webProjectRuns(list, 'p1', '', t).map((r) => r.id), ['p1', 'p2', 'new', 'old'])
  // An older Host sends no order: pinned rows fall back to activity.
  const legacy = list.map((r) => ({ ...r, pin_order: undefined }))
  assert.deepEqual(webProjectRuns(legacy, 'p1', '', t).map((r) => r.id), ['p2', 'p1', 'new', 'old'])
})
