import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  emptyNav,
  pushNav,
  popNav,
  topNav,
  hasNavLayer,
  removeNav,
  popClosed,
  navCountThrough,
  createNavDriver,
  driverPush,
  driverBack,
  driverLanded,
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

describe('popClosed', () => {
  const openSet = (...open) => (layer) => open.includes(layer)

  it('pops only the sheets that closed when several are stacked', () => {
    const s = pushNav(pushNav(pushNav(emptyNav(), 'run'), 'sheet'), 'sheet')
    // One sheet still open: the second 'sheet' entry is stale.
    const r = popClosed(s, (layer, i) => layer !== 'sheet' || navCountThrough(s, 'sheet', i) <= 1)
    assert.equal(r.popped, 1)
    assert.deepEqual(r.state.stack, ['run', 'sheet'])
  })

  it('pops the closed top layer so its history entry can be consumed', () => {
    const s = pushNav(pushNav(emptyNav(), 'run'), 'file-viewer')
    const r = popClosed(s, openSet('run'))
    assert.equal(r.popped, 1)
    assert.deepEqual(r.state.stack, ['run'])
  })

  it('pops every stale layer on top at once (a tab switch closing several)', () => {
    const s = pushNav(pushNav(pushNav(emptyNav(), 'settings-page'), 'more-sheet'), 'project-picker')
    const r = popClosed(s, openSet())
    assert.equal(r.popped, 3)
    assert.deepEqual(r.state.stack, [])
  })

  it('pops repeated run layers (worker opened from its conductor) when the session closes', () => {
    const s = pushNav(pushNav(emptyNav(), 'run'), 'run')
    const r = popClosed(s, openSet())
    assert.equal(r.popped, 2)
  })

  it('consumes a Slack thread closed by its own back button', () => {
    const s = pushNav(pushNav(emptyNav(), 'more-sheet'), 'slack-thread')
    const r = popClosed(s, openSet('more-sheet'))
    assert.equal(r.popped, 1)
    assert.deepEqual(r.state.stack, ['more-sheet'])
  })

  it('stops at the first open layer', () => {
    const s = pushNav(pushNav(pushNav(emptyNav(), 'note-editor'), 'run'), 'changed-files')
    const r = popClosed(s, openSet('run'))
    assert.equal(r.popped, 1)
    assert.deepEqual(r.state.stack, ['note-editor', 'run'])
  })

  it('returns the same state when the top is still open', () => {
    const s = pushNav(emptyNav(), 'run')
    const r = popClosed(s, openSet('run'))
    assert.equal(r.popped, 0)
    assert.equal(r.state, s)
  })

  it('is a no-op on an empty stack', () => {
    const r = popClosed(emptyNav(), openSet())
    assert.equal(r.popped, 0)
    assert.deepEqual(r.state.stack, [])
  })
})

describe('nav driver', () => {
  it('pushes straight away when nothing is in flight', () => {
    const d = createNavDriver()
    assert.deepEqual(driverPush(d, 'run'), { push: ['run'] })
  })

  it('holds a push made in the same tick as a back traversal until it lands', () => {
    const d = createNavDriver()
    assert.deepEqual(driverBack(d, 1), { go: -1 })
    assert.deepEqual(driverPush(d, 'run'), {})
    assert.deepEqual(driverLanded(d), { push: ['run'] })
    assert.equal(d.inFlight, false)
  })

  it('serialises a second back request behind the one in flight', () => {
    const d = createNavDriver()
    assert.deepEqual(driverBack(d, 1), { go: -1 })
    assert.deepEqual(driverBack(d, 2), {})
    assert.deepEqual(driverLanded(d), { go: -2 }, 'the backlog goes next, still ours')
    assert.equal(d.inFlight, true)
    assert.deepEqual(driverLanded(d), {})
    assert.equal(d.inFlight, false)
  })

  it('a layer pushed and closed while in flight never touches history', () => {
    const d = createNavDriver()
    driverBack(d, 1)
    driverPush(d, 'file-viewer')
    assert.deepEqual(driverBack(d, 1), {}, 'cancels the owed push instead of going back')
    assert.deepEqual(driverLanded(d), {})
  })

  it('pending pushes wait for the backlog too, in order', () => {
    const d = createNavDriver()
    driverBack(d, 1)
    driverBack(d, 1)
    driverPush(d, 'run')
    driverPush(d, 'changed-files')
    assert.deepEqual(driverLanded(d), { go: -1 })
    assert.deepEqual(driverLanded(d), { push: ['run', 'changed-files'] })
  })

  it('a back of zero does nothing', () => {
    const d = createNavDriver()
    assert.deepEqual(driverBack(d, 0), {})
    assert.equal(d.inFlight, false)
  })
})
