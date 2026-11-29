// Unit tests for lib/errorBoundary.ts.
// Run: node --test src/lib/__tests__/errorBoundary.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { describeError, isFatalRenderError, isScreenLevel } from '../errorBoundary.ts'

test('render, setup and lazy-load errors are fatal (dev labels and prod codes)', () => {
  for (const info of ['render function', 'setup function', 'async component loader']) {
    assert.equal(isFatalRenderError(info), true, info)
  }
  for (const code of ['0', '1', '13']) {
    assert.equal(isFatalRenderError(`https://vuejs.org/error-reference/#runtime-${code}`), true, code)
  }
})

test('handler, watcher and hook errors leave the screen alone', () => {
  for (const info of ['component event handler', 'native event handler', 'watcher callback', 'mounted hook']) {
    assert.equal(isFatalRenderError(info), false, info)
  }
  for (const code of ['3', '5', '6', 'm', '10']) {
    assert.equal(isFatalRenderError(`https://vuejs.org/error-reference/#runtime-${code}`), false, code)
  }
})

test('describeError reads errors, strings and other values', () => {
  assert.equal(describeError(new Error('boom')), 'boom')
  assert.equal(describeError(new TypeError()), 'TypeError')
  assert.equal(describeError('plain'), 'plain')
  assert.equal(describeError({ a: 1 }), '{"a":1}')
  assert.equal(describeError(undefined), 'undefined')
})

test('isScreenLevel: the screen below wrappers, not what it renders', () => {
  const boundary = { type: { __name: 'ErrorBoundary' }, parent: null }
  const routerView = { type: { name: 'RouterView' }, parent: boundary }
  const keepAlive = { type: { name: 'KeepAlive', __isKeepAlive: true }, parent: routerView }
  const screen = { type: { __name: 'RunView' }, parent: keepAlive }
  const bubble = { type: { __name: 'StreamLog' }, parent: screen }
  const asyncWrap = { type: { name: 'AsyncComponentWrapper', __asyncLoader: () => {} }, parent: boundary }
  const surface = { type: { __name: 'CalendarView' }, parent: asyncWrap }
  const deepAsync = { type: { __asyncLoader: () => {} }, parent: surface }
  const outsider = { type: { __name: 'Other' }, parent: null }
  assert.equal(isScreenLevel(screen, boundary), true)
  assert.equal(isScreenLevel(keepAlive, boundary), true)
  assert.equal(isScreenLevel(asyncWrap, boundary), true)
  assert.equal(isScreenLevel(surface, boundary), true)
  assert.equal(isScreenLevel(bubble, boundary), false)
  assert.equal(isScreenLevel(deepAsync, boundary), false)
  assert.equal(isScreenLevel(outsider, boundary), false)
})
