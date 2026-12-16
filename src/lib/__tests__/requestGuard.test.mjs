// Run: node --test src/lib/__tests__/requestGuard.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { createRequestGuard } from '../requestGuard.ts'

test('only the newest request is current', () => {
  const g = createRequestGuard()
  const first = g.begin()
  assert.equal(first(), true)
  const second = g.begin()
  assert.equal(first(), false)
  assert.equal(second(), true)
})

test('cancel drops the running request, a later one is current again', () => {
  const g = createRequestGuard()
  const first = g.begin()
  g.cancel()
  assert.equal(first(), false)
  assert.equal(g.begin()(), true)
})

test('nothing is current after dispose, even a request started later', () => {
  const g = createRequestGuard()
  const first = g.begin()
  assert.equal(g.isDisposed(), false)
  g.dispose()
  assert.equal(g.isDisposed(), true)
  assert.equal(first(), false)
  assert.equal(g.begin()(), false)
})
