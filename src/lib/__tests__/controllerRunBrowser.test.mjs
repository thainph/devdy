// Unit tests for lib/controllerRunBrowser.ts (the phone session list's tap slop).
// Run: node --test src/lib/__tests__/controllerRunBrowser.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { exceedsTapSlop } from '../controllerRunBrowser.ts'

test('a touch within the slop is still a tap; beyond it is a scroll', () => {
  const start = { x: 100, y: 100 }
  assert.equal(exceedsTapSlop(start, { x: 100, y: 100 }), false)
  assert.equal(exceedsTapSlop(start, { x: 106, y: 108 }), false) // exactly 10px
  assert.equal(exceedsTapSlop(start, { x: 100, y: 111 }), true)
  assert.equal(exceedsTapSlop(start, { x: 93, y: 94 }), false)
  assert.equal(exceedsTapSlop(start, { x: 100, y: 60 }), true)
  assert.equal(exceedsTapSlop(start, { x: 104, y: 100 }, 3), true)
})
