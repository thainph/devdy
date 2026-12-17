// Unit tests for lib/screenPresence.ts (is a view in front of the user).
// Run: node --test src/lib/__tests__/screenPresence.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { screenPresence } from '../screenPresence.ts'

function page(hidden = false) {
  const listeners = new Set()
  return {
    isHidden: () => hidden,
    onChange(cb) {
      listeners.add(cb)
      return () => listeners.delete(cb)
    },
    set(h) {
      hidden = h
      for (const cb of [...listeners]) cb()
    },
    get listenerCount() { return listeners.size },
  }
}

test('on screen from the start, without ever being activated', () => {
  assert.equal(screenPresence(() => {}, page()).onScreen(), true)
  assert.equal(screenPresence(() => {}, page(true)).onScreen(), false)
  assert.equal(screenPresence(() => {}, null).onScreen(), true)
})

test('needs both an active view and a visible page', () => {
  const src = page()
  const changes = []
  const p = screenPresence(v => changes.push(v), src)
  p.setActive(false)
  src.set(true)
  src.set(false) // the page is back, the view is still parked
  assert.equal(p.onScreen(), false)
  p.setActive(true)
  src.set(true)
  p.setActive(true)
  src.set(false)
  assert.deepEqual(changes, [false, true, false, true])
})

test('stop removes the page listener', () => {
  const src = page()
  const changes = []
  const p = screenPresence(v => changes.push(v), src)
  assert.equal(src.listenerCount, 1)
  p.stop()
  assert.equal(src.listenerCount, 0)
  src.set(true)
  assert.deepEqual(changes, [])
})
