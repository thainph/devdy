// Unit tests for lib/conductorRunning.ts.
// Run: node --test src/lib/__tests__/conductorRunning.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { conductorsWithRunningWorker } from '../conductorRunning.ts'

const none = () => undefined

test('a worker running in another project still marks its conductor running', () => {
  const onScreen = [{ id: 'c1', status: 'done', conductor_run_id: null }]
  const meta = [
    { id: 'c1', status: 'done', conductor_run_id: null },
    { id: 'w1', status: 'running', conductor_run_id: 'c1' }, // other project
  ]
  assert.deepEqual([...conductorsWithRunningWorker([onScreen, meta], none)], ['c1'])
})

test('live status wins over the row copy', () => {
  const rows = [
    { id: 'w1', status: 'running', conductor_run_id: 'c1' },
    { id: 'w2', status: 'done', conductor_run_id: 'c2' },
  ]
  const live = { w1: 'done', w2: 'running' }
  const got = conductorsWithRunningWorker([rows], (id) => live[id])
  assert.deepEqual([...got], ['c2'])
})

test('a row listed in both sets is judged once (first copy)', () => {
  const onScreen = [{ id: 'w1', status: 'done', conductor_run_id: 'c1' }]
  const meta = [{ id: 'w1', status: 'running', conductor_run_id: 'c1' }]
  assert.equal(conductorsWithRunningWorker([onScreen, meta], none).size, 0)
})

test('non-workers are ignored', () => {
  const rows = [{ id: 'r', status: 'running', conductor_run_id: null }]
  assert.equal(conductorsWithRunningWorker([rows], none).size, 0)
})
