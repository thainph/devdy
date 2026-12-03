// Unit tests for lib/remoteTodoUndo.ts (Remote Controller "Done · Undo" toast).
// Run: node --test src/lib/__tests__/remoteTodoUndo.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createDoneQueue, TODO_UNDO_MS } from '../remoteTodoUndo.ts'

/** A queue on a fake clock: `fire()` runs the armed timer. */
function setup() {
  const committed = []
  const changes = []
  let armed = null
  let armedMs = null
  const q = createDoneQueue({
    commit: (id) => committed.push(id),
    onChange: (p) => changes.push(p?.id ?? null),
    setTimer: (fn, ms) => {
      armed = fn
      armedMs = ms
      return fn
    },
    clearTimer: (h) => {
      if (armed === h) armed = null
    },
  })
  return {
    q,
    committed,
    changes,
    fire: () => armed?.(),
    armed: () => armed,
    armedMs: () => armedMs,
  }
}

test('mark: nothing is sent until the delay runs out, then it is committed', () => {
  const s = setup()
  s.q.mark({ id: 'a', title: 'A' })
  assert.deepEqual(s.committed, [])
  assert.equal(s.q.current()?.id, 'a')
  assert.equal(s.armedMs(), TODO_UNDO_MS)
  s.fire()
  assert.deepEqual(s.committed, ['a'])
  assert.equal(s.q.current(), null)
  assert.deepEqual(s.changes, ['a', null])
})

test('undo: drops the pending todo without sending and disarms the timer', () => {
  const s = setup()
  s.q.mark({ id: 'a', title: 'A' })
  assert.equal(s.q.undo(), 'a')
  assert.equal(s.armed(), null)
  assert.deepEqual(s.committed, [])
  assert.equal(s.q.current(), null)
  assert.deepEqual(s.changes, ['a', null])
})

test('undo with nothing pending is a no-op', () => {
  const s = setup()
  assert.equal(s.q.undo(), null)
  assert.deepEqual(s.changes, [])
})

test('a second tick commits the first right away (one toast at a time)', () => {
  const s = setup()
  s.q.mark({ id: 'a', title: 'A' })
  s.q.mark({ id: 'b', title: 'B' })
  assert.deepEqual(s.committed, ['a'])
  assert.equal(s.q.current()?.id, 'b')
  s.fire()
  assert.deepEqual(s.committed, ['a', 'b'])
})

test('ticking the pending todo again does not restart or double-send it', () => {
  const s = setup()
  s.q.mark({ id: 'a', title: 'A' })
  s.q.mark({ id: 'a', title: 'A' })
  s.fire()
  assert.deepEqual(s.committed, ['a'])
})

test('flush: commits now (toast closed / screen left); idempotent', () => {
  const s = setup()
  s.q.mark({ id: 'a', title: 'A' })
  s.q.flush()
  s.q.flush()
  assert.deepEqual(s.committed, ['a'])
  assert.equal(s.armed(), null)
})
