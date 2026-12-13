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
  sheetLayer,
  sheetHandleOf,
  openLayerBelowTop,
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
    s = pushNav(s, 'project-page')
    assert.deepEqual(s.stack, ['run', 'project-page'])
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
    const s = pushNav(pushNav(emptyNav(), 'run'), 'project-page')
    assert.ok(hasNavLayer(s, 'run'))
    assert.ok(hasNavLayer(s, 'project-page'))
  })

  it('returns false when the layer is not in the stack', () => {
    const s = pushNav(emptyNav(), 'run')
    assert.equal(hasNavLayer(s, 'note-editor'), false)
  })
})

describe('removeNav', () => {
  it('removes all occurrences of a layer', () => {
    let s = pushNav(pushNav(pushNav(emptyNav(), 'run'), 'project-page'), 'project-page')
    s = removeNav(s, 'project-page')
    assert.deepEqual(s.stack, ['run'])
  })

  it('is a no-op when the layer is not present', () => {
    const s = pushNav(emptyNav(), 'run')
    assert.deepEqual(removeNav(s, 'note-editor').stack, ['run'])
  })
})

describe('popClosed', () => {
  const openSet = (...open) => (layer) => open.includes(layer)

  it('matches sheet entries to their own sheet, not by count', () => {
    // The workers sheet closed while its row opened a worker in the same tick:
    // [run, sheet:1 (dead), run]; then a new sheet opens on the worker.
    const s = [sheetLayer(1), 'run', sheetLayer(2)].reduce(pushNav, pushNav(emptyNav(), 'run'))
    const open = new Set(['run', sheetLayer(2)])
    const r = popClosed(s, (l) => open.has(l))
    assert.equal(r.popped, 0, 'the new sheet keeps its entry')
    // Back closes sheet 2, then the worker (back to the conductor): only then
    // is the dead entry of sheet 1 on top, and consumed.
    open.delete(sheetLayer(2))
    const after = popClosed(popNav(popClosed(s, (l) => open.has(l)).state).state, (l) => open.has(l))
    assert.deepEqual(after.state.stack, ['run'])
    assert.equal(after.popped, 1)
  })

  it('pops the closed top layer so its history entry can be consumed', () => {
    const s = pushNav(pushNav(emptyNav(), 'run'), 'file-viewer')
    const r = popClosed(s, openSet('run'))
    assert.equal(r.popped, 1)
    assert.deepEqual(r.state.stack, ['run'])
  })

  it('pops every stale layer on top at once (a tab switch closing several)', () => {
    const s = pushNav(pushNav(pushNav(emptyNav(), 'settings-page'), 'project-page'), 'project-picker')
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
    const s = pushNav(pushNav(emptyNav(), 'project-page'), 'slack-thread')
    const r = popClosed(s, openSet('project-page'))
    assert.equal(r.popped, 1)
    assert.deepEqual(r.state.stack, ['project-page'])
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

describe('sheet layers', () => {
  it('round-trips a handle and rejects other layers', () => {
    assert.equal(sheetHandleOf(sheetLayer(7)), 7)
    assert.equal(sheetHandleOf('run'), null)
    assert.equal(sheetHandleOf('project-page'), null)
  })
})

describe('openLayerBelowTop', () => {
  it('skips dead entries under the top layer', () => {
    const s = [sheetLayer(1), 'run'].reduce(pushNav, pushNav(emptyNav(), 'run'))
    assert.equal(openLayerBelowTop(s, (l) => l === 'run'), 'run')
  })

  it('is null with nothing open underneath', () => {
    assert.equal(openLayerBelowTop(pushNav(emptyNav(), 'run'), () => true), null)
    const s = pushNav(pushNav(emptyNav(), sheetLayer(3)), 'run')
    assert.equal(openLayerBelowTop(s, (l) => l === 'run'), null)
  })
})
