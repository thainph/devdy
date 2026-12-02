// Unit tests for src/controller/outbox.ts (offline message queue, B6).
// Run: node --test src/lib/__tests__/controllerOutbox.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createOutbox } from '../../controller/outbox.ts'

test('enqueue adds entries in arrival order', () => {
  const q = createOutbox()
  const id1 = q.enqueue({ text: 'hello', mentions: [], attachments: [] })
  const id2 = q.enqueue({ text: 'world', mentions: [], attachments: [] })
  assert.equal(q.size(), 2)
  const entries = q.peek()
  assert.equal(entries[0].id, id1)
  assert.equal(entries[1].id, id2)
  assert.equal(entries[0].text, 'hello')
  assert.equal(entries[1].text, 'world')
})

test('enqueue assigns unique ids', () => {
  const q = createOutbox()
  const a = q.enqueue({ text: 'a', mentions: [], attachments: [] })
  const b = q.enqueue({ text: 'b', mentions: [], attachments: [] })
  assert.notEqual(a, b)
  assert.equal(typeof a, 'string')
})

test('enqueue records a queuedAt timestamp', () => {
  const before = Date.now()
  const q = createOutbox()
  q.enqueue({ text: 'ts', mentions: [], attachments: [] })
  const after = Date.now()
  const { queuedAt } = q.peek()[0]
  assert.ok(queuedAt >= before && queuedAt <= after)
})

test('cancel removes an entry by id', () => {
  const q = createOutbox()
  const id1 = q.enqueue({ text: 'a', mentions: [], attachments: [] })
  const id2 = q.enqueue({ text: 'b', mentions: [], attachments: [] })
  assert.equal(q.cancel(id1), true)
  assert.equal(q.size(), 1)
  assert.equal(q.peek()[0].id, id2)
})

test('cancel returns false for an unknown id', () => {
  const q = createOutbox()
  q.enqueue({ text: 'x', mentions: [], attachments: [] })
  assert.equal(q.cancel('unknown-id'), false)
  assert.equal(q.size(), 1)
})

test('drain returns all entries in order and clears the queue', () => {
  const q = createOutbox()
  q.enqueue({ text: 'x', mentions: [], attachments: [] })
  q.enqueue({ text: 'y', mentions: [], attachments: [] })
  const drained = q.drain()
  assert.equal(drained.length, 2)
  assert.equal(drained[0].text, 'x')
  assert.equal(drained[1].text, 'y')
  assert.equal(q.size(), 0)
})

test('drain on empty queue returns empty array', () => {
  const q = createOutbox()
  assert.deepEqual(q.drain(), [])
})

test('peek reflects subsequent enqueue calls live', () => {
  const q = createOutbox()
  const view = q.peek()
  assert.equal(view.length, 0)
  q.enqueue({ text: 'z', mentions: [], attachments: [] })
  assert.equal(view.length, 1)
  assert.equal(view[0].text, 'z')
})

test('peek reflects cancel live', () => {
  const q = createOutbox()
  const id = q.enqueue({ text: 'del', mentions: [], attachments: [] })
  const view = q.peek()
  assert.equal(view.length, 1)
  q.cancel(id)
  assert.equal(view.length, 0)
})

test('attachments are stored intact', () => {
  const q = createOutbox()
  const att = { name: 'img.png', mime: 'image/png', data_base64: 'abc123' }
  q.enqueue({ text: '', mentions: [], attachments: [att] })
  const { attachments } = q.peek()[0]
  assert.equal(attachments.length, 1)
  assert.deepEqual(attachments[0], att)
})

test('mentions are stored intact', () => {
  const q = createOutbox()
  q.enqueue({ text: 'check `src/foo.ts`', mentions: ['src/foo.ts'], attachments: [] })
  assert.deepEqual(q.peek()[0].mentions, ['src/foo.ts'])
})
