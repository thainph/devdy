import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  emptyNav,
  pushNav,
  popNav,
  topNav,
  hasNavLayer,
  removeNav,
} from '../controllerNavHistory.ts'

describe('emptyNav', () => {
  it('returns an empty stack', () => {
    const s = emptyNav()
    assert.deepEqual(s.stack, [])
  })
})

describe('pushNav', () => {
  it('adds a layer to the top', () => {
    const s = pushNav(emptyNav(), 'run')
    assert.deepEqual(s.stack, ['run'])
  })

  it('stacks multiple layers', () => {
    let s = pushNav(emptyNav(), 'run')
    s = pushNav(s, 'more-sheet')
    assert.deepEqual(s.stack, ['run', 'more-sheet'])
  })

  it('does not mutate the input state', () => {
    const before = emptyNav()
    pushNav(before, 'run')
    assert.deepEqual(before.stack, [])
  })
})

describe('popNav', () => {
  it('pops the top layer', () => {
    let s = pushNav(emptyNav(), 'run')
    s = pushNav(s, 'note-editor')
    const { state, layer } = popNav(s)
    assert.equal(layer, 'note-editor')
    assert.deepEqual(state.stack, ['run'])
  })

  it('returns null layer on empty stack', () => {
    const { state, layer } = popNav(emptyNav())
    assert.equal(layer, null)
    assert.deepEqual(state.stack, [])
  })

  it('does not mutate the input state', () => {
    const before = pushNav(emptyNav(), 'run')
    popNav(before)
    assert.deepEqual(before.stack, ['run'])
  })
})

describe('topNav', () => {
  it('returns top layer', () => {
    let s = pushNav(emptyNav(), 'run')
    s = pushNav(s, 'project-picker')
    assert.equal(topNav(s), 'project-picker')
  })

  it('returns null on empty stack', () => {
    assert.equal(topNav(emptyNav()), null)
  })
})

describe('hasNavLayer', () => {
  it('returns true when the layer is in the stack', () => {
    const s = pushNav(pushNav(emptyNav(), 'run'), 'more-sheet')
    assert.ok(hasNavLayer(s, 'run'))
    assert.ok(hasNavLayer(s, 'more-sheet'))
  })

  it('returns false when the layer is not in the stack', () => {
    const s = pushNav(emptyNav(), 'run')
    assert.equal(hasNavLayer(s, 'note-editor'), false)
  })
})

describe('removeNav', () => {
  it('removes all occurrences of a layer', () => {
    let s = pushNav(pushNav(pushNav(emptyNav(), 'run'), 'more-sheet'), 'more-sheet')
    s = removeNav(s, 'more-sheet')
    assert.deepEqual(s.stack, ['run'])
  })

  it('is a no-op when the layer is not present', () => {
    const s = pushNav(emptyNav(), 'run')
    assert.deepEqual(removeNav(s, 'note-editor').stack, ['run'])
  })
})
