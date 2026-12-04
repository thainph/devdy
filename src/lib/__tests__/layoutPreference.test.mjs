// Unit tests for controller/layoutPreference.ts (auto / phone / desktop layout).
// Run: node --test src/lib/__tests__/layoutPreference.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { showsDesktopLayout } from '../../controller/layoutPreference.ts'

test('auto follows the 1024px breakpoint', () => {
  assert.equal(showsDesktopLayout('auto', true), true)
  assert.equal(showsDesktopLayout('auto', false), false)
})

test('desktop is the desktop layout at any width; phone never is', () => {
  assert.equal(showsDesktopLayout('desktop', false), true)
  assert.equal(showsDesktopLayout('desktop', true), true)
  assert.equal(showsDesktopLayout('phone', true), false)
  assert.equal(showsDesktopLayout('phone', false), false)
})
