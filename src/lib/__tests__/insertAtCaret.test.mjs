import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import { insertAtCaret } from '../insertAtCaret.ts'

describe('insertAtCaret', () => {
  it('inserts into empty text', () => {
    const r = insertAtCaret('', 0, 'hello')
    assert.equal(r.value, 'hello')
    assert.equal(r.caret, 5)
  })

  it('appends at end when caret is at end', () => {
    const r = insertAtCaret('foo', 3, 'bar')
    assert.equal(r.value, 'foo\nbar')
    assert.equal(r.caret, 7)
  })

  it('no separator added when text already ends with newline', () => {
    const r = insertAtCaret('foo\n', 4, 'bar')
    assert.equal(r.value, 'foo\nbar')
    assert.equal(r.caret, 7)
  })

  it('inserts mid-text at caret position', () => {
    // cursor is between 'foo' and 'baz', no newline before caret
    const r = insertAtCaret('foobaz', 3, 'bar')
    assert.equal(r.value, 'foo\nbarbaz')
    assert.equal(r.caret, 7)
  })

  it('inserts mid-text when line break is right before caret', () => {
    // cursor right after a newline — no extra separator needed
    const r = insertAtCaret('foo\nbaz', 4, 'bar')
    assert.equal(r.value, 'foo\nbarbaz')
    assert.equal(r.caret, 7)
  })

  it('caret lands after inserted block, not after trailing text', () => {
    const r = insertAtCaret('abc', 3, 'xyz')
    assert.equal(r.value, 'abc\nxyz')
    assert.equal(r.caret, 7)
  })

  it('handles multiline body', () => {
    const r = insertAtCaret('prefix', 6, 'line1\nline2')
    assert.equal(r.value, 'prefix\nline1\nline2')
    assert.equal(r.caret, 18)
  })
})
