// Tests for src/lib/streamFade.ts (how a text node is cut into fade pieces)
// Run: node --test src/lib/__tests__/streamFade.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { fadePieces } from '../streamFade.ts'

const seg = (start, end, opacity) => ({ start, end, opacity })

test('fadePieces: a node no segment touches is left alone', () => {
  assert.equal(fadePieces('hello', 0, [seg(5, 9, 0.5)]), null)
  assert.equal(fadePieces('hello', 10, [seg(0, 10, 0.5)]), null)
  assert.equal(fadePieces('hello', 0, []), null)
})

test('fadePieces: a node wholly inside one segment is one fading piece', () => {
  assert.deepEqual(fadePieces('hello', 10, [seg(8, 20, 0.4)]), [{ text: 'hello', opacity: 0.4 }])
})

test('fadePieces: the fading tail of a node', () => {
  // Node covers offsets 100..111; the fade starts at 106.
  assert.deepEqual(fadePieces('hello world', 100, [seg(106, 140, 0.2)]), [
    { text: 'hello ', opacity: null },
    { text: 'world', opacity: 0.2 },
  ])
})

test('fadePieces: several segments, with plain text between and after', () => {
  assert.deepEqual(fadePieces('abcdefghij', 0, [seg(2, 4, 0.9), seg(4, 6, 0.6), seg(8, 9, 0.3)]), [
    { text: 'ab', opacity: null },
    { text: 'cd', opacity: 0.9 },
    { text: 'ef', opacity: 0.6 },
    { text: 'gh', opacity: null },
    { text: 'i', opacity: 0.3 },
    { text: 'j', opacity: null },
  ])
})

test('fadePieces: the pieces always join back to the node text', () => {
  const data = 'The redirect target was read before the cookie.'
  for (const start of [0, 7, 30]) {
    const segs = [seg(start + 3, start + 9, 0.8), seg(start + 20, start + 200, 0.1)]
    const pieces = fadePieces(data, start, segs)
    assert.equal(pieces.map((p) => p.text).join(''), data)
    assert.ok(pieces.every((p) => p.text.length > 0))
  }
})
