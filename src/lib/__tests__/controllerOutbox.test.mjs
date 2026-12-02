// Unit tests for src/controller/outbox.ts (offline message queue, B6).
// Run: node --test src/lib/__tests__/controllerOutbox.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createOutbox } from '../../controller/outbox.ts'

const msg = (runId, text) => ({ runId, text, mentions: [], attachments: [] })

test('enqueue adds queued entries in arrival order with unique ids', () => {
  const q = createOutbox()
  const id1 = q.enqueue(msg('r1', 'hello'))
  const id2 = q.enqueue(msg('r1', 'world'))
  assert.notEqual(id1, id2)
  assert.deepEqual(q.peek().map((e) => [e.id, e.text, e.status]), [[id1, 'hello', 'queued'], [id2, 'world', 'queued']])
  assert.equal(typeof q.peek()[0].queuedAt, 'number')
})

test('entries stay with the run they were typed in', () => {
  const q = createOutbox()
  q.enqueue(msg('r1', 'a'))
  q.enqueue(msg('r2', 'b'))
  q.enqueue(msg('r1', 'c'))
  assert.deepEqual(q.forRun('r1').map((e) => e.text), ['a', 'c'])
  assert.deepEqual(q.forRun('r2').map((e) => e.text), ['b'])
  assert.deepEqual(q.runIds().sort(), ['r1', 'r2'])
})

test('next is strictly sequential per run: nothing while one is in flight', () => {
  const q = createOutbox()
  const a = q.enqueue(msg('r1', 'a'))
  const b = q.enqueue(msg('r1', 'b'))
  const c = q.enqueue(msg('r2', 'c'))
  assert.equal(q.next('r1').id, a)
  q.markSending(a)
  assert.equal(q.next('r1'), null, 'r1 waits for its first ack')
  assert.equal(q.next('r2').id, c, 'other runs are independent')
  assert.equal(q.delivered(a), true)
  assert.equal(q.next('r1').id, b)
})

test('requeue puts a failed send back in its place', () => {
  const q = createOutbox()
  const a = q.enqueue(msg('r1', 'a'))
  q.enqueue(msg('r1', 'b'))
  q.markSending(a)
  q.requeue(a)
  assert.equal(q.next('r1').id, a)
  assert.equal(q.peek()[0].status, 'queued')
})

test('delivered is idempotent (late ack after a re-send)', () => {
  const q = createOutbox()
  const a = q.enqueue(msg('r1', 'a'))
  q.markSending(a)
  assert.equal(q.delivered(a), true)
  assert.equal(q.delivered(a), false)
  assert.equal(q.size(), 0)
})

test('cancel removes a queued entry but not one in flight', () => {
  const q = createOutbox()
  const a = q.enqueue(msg('r1', 'a'))
  const b = q.enqueue(msg('r1', 'b'))
  q.markSending(a)
  assert.equal(q.cancel(a), false)
  assert.equal(q.cancel(b), true)
  assert.equal(q.cancel('nope'), false)
  assert.deepEqual(q.peek().map((e) => e.id), [a])
})

test('reconcile orphans entries of unknown runs, never re-targets them, and heals', () => {
  const q = createOutbox()
  q.enqueue(msg('gone', 'x'))
  const keep = q.enqueue(msg('r1', 'y'))
  let known = new Set(['r1'])
  assert.equal(q.reconcile((id) => known.has(id)), 1)
  assert.equal(q.next('gone'), null)
  assert.deepEqual(q.runIds(), ['r1'])
  assert.equal(q.next('r1').id, keep)
  assert.equal(q.reconcile((id) => known.has(id)), 0, 'already orphaned is not re-counted')
  known = new Set(['r1', 'gone'])
  q.reconcile((id) => known.has(id))
  assert.equal(q.next('gone').text, 'x')
})

test('reconcile leaves an in-flight entry alone', () => {
  const q = createOutbox()
  const a = q.enqueue(msg('r1', 'a'))
  q.markSending(a)
  assert.equal(q.reconcile(() => false), 0)
  assert.equal(q.peek()[0].status, 'sending')
})

test('attachments and mentions are stored intact', () => {
  const q = createOutbox()
  const att = { name: 'img.png', mime: 'image/png', data_base64: 'abc' }
  q.enqueue({ runId: 'r1', text: '', mentions: ['src/a.ts'], attachments: [att] })
  assert.deepEqual(q.peek()[0].attachments, [att])
  assert.deepEqual(q.peek()[0].mentions, ['src/a.ts'])
})
