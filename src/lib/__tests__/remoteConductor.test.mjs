// Unit tests for lib/remoteConductor.ts (Remote Controller: conductor workers strip).
// Run: node --test src/lib/__tests__/remoteConductor.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  clampMaxWorkers,
  modelPill,
  parentConductor,
  stripRows,
  workerAwaiting,
  workerLabel,
  workerSummary,
} from '../remoteConductor.ts'

const w = (id, status, extra = {}) => ({ id, status, engine: 'claude', ...extra })

test('a worker is awaiting when the Host says so or a prompt is held here', () => {
  const none = new Set()
  assert.equal(workerAwaiting(w('a', 'running'), none), false)
  assert.equal(workerAwaiting(w('a', 'running', { awaiting_permission: true }), none), true)
  assert.equal(workerAwaiting(w('a', 'running'), new Set(['a'])), true)
})

test('strip rows put waiting workers first, then running, keeping Host order', () => {
  const rows = stripRows(
    [w('idle1', 'idle'), w('run1', 'running'), w('wait', 'running'), w('run2', 'running'), w('fail', 'failed')],
    new Set(['wait']),
  )
  assert.deepEqual(rows.map((r) => r.id), ['wait', 'run1', 'run2', 'idle1', 'fail'])
  assert.equal(rows[0].awaiting, true)
  assert.equal(rows[1].awaiting, false)
})

test('summary counts running and waiting workers', () => {
  const s = workerSummary(
    [w('a', 'running'), w('b', 'running', { awaiting_permission: true }), w('c', 'idle')],
    new Set(['c']),
  )
  assert.deepEqual(s, { total: 3, running: 2, awaiting: 2 })
})

test('labels join role and title, falling back to the short id', () => {
  assert.equal(workerLabel(w('abcdef123456', 'idle', { role_label: 'impl', title: '#812 export' })), 'impl · #812 export')
  assert.equal(workerLabel(w('abcdef123456', 'idle', { role_label: 'review' })), 'review')
  assert.equal(workerLabel(w('abcdef123456', 'idle', { title: ' Fix ' })), 'Fix')
  assert.equal(workerLabel(w('abcdef123456', 'idle', { role_label: ' ', title: null })), 'abcdef12')
})

test('model pill is compact and falls back to the engine', () => {
  assert.equal(modelPill(w('a', 'idle', { model: 'claude-sonnet-4-6[1m]' })), 'sonnet-4-6')
  assert.equal(modelPill(w('a', 'idle', { model: 'gpt-5.5', engine: 'codex' })), 'gpt-5.5')
  assert.equal(modelPill({ id: 'a', status: 'idle', engine: 'codex', model: null }), 'codex')
})

test('the cap is clamped to the Host bounds', () => {
  assert.equal(clampMaxWorkers(0), 1)
  assert.equal(clampMaxWorkers(3.6), 4)
  assert.equal(clampMaxWorkers(500), 100)
  assert.equal(clampMaxWorkers(Number.NaN), 1)
})

test('back from a worker goes to its conductor', () => {
  const parents = { w1: 'c1' }
  assert.equal(parentConductor('w1', parents), 'c1')
  assert.equal(parentConductor('c1', parents), null)
  assert.equal(parentConductor(null, parents), null)
})
