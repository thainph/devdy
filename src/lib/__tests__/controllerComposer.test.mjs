import { describe, it } from 'node:test'
import assert from 'node:assert/strict'
import {
  composerButtonMode,
  composerHeights,
  createLongPressGuard,
  createTapConfirm,
  editNeedsConfirm,
  foldedChips,
  foldedStatusTone,
  isKeyboardOpen,
  permissionStartsExpanded,
  splitFilePath,
} from '../controllerComposer.ts'

function fakeTimers() {
  let seq = 0
  const pending = new Map()
  return {
    timers: {
      setTimeout: (fn, ms) => {
        const id = ++seq
        pending.set(id, { fn, ms })
        return id
      },
      clearTimeout: (id) => pending.delete(id),
    },
    fire() {
      const all = [...pending.entries()]
      pending.clear()
      for (const [, { fn }] of all) fn()
    },
    get size() {
      return pending.size
    },
    get lastMs() {
      return [...pending.values()].at(-1)?.ms
    },
  }
}

describe('composerButtonMode', () => {
  it('sends when there is something to send, else opens the menu', () => {
    assert.equal(composerButtonMode({ hasContent: true }), 'send')
    assert.equal(composerButtonMode({ hasContent: false }), 'menu')
  })
})

describe('composerHeights', () => {
  it('sizes to the visible height (above the keyboard)', () => {
    assert.deepEqual(composerHeights(400, 900), { max: 120, expanded: 200 })
  })
  it('falls back to the layout height before the first reading', () => {
    assert.deepEqual(composerHeights(null, 800), { max: 240, expanded: 400 })
    assert.deepEqual(composerHeights(0, 800), { max: 240, expanded: 400 })
  })
  it('never caps below a few lines', () => {
    assert.deepEqual(composerHeights(100, 100), { max: 72, expanded: 72 })
  })
})

describe('isKeyboardOpen', () => {
  it('detects a visual viewport well below the layout one', () => {
    assert.equal(isKeyboardOpen(844, 500), true)
    assert.equal(isKeyboardOpen(844, 800), false)
    assert.equal(isKeyboardOpen(844, null), false)
    assert.equal(isKeyboardOpen(0, 400), false)
  })
})

describe('createTapConfirm', () => {
  it('arms on the first tap and confirms on the second', () => {
    const t = fakeTimers()
    const states = []
    let confirmed = 0
    const c = createTapConfirm({ onConfirm: () => confirmed++, onChange: (a) => states.push(a), timers: t.timers })
    assert.equal(c.tap(), 'armed')
    assert.equal(c.armed, true)
    assert.equal(t.lastMs, 3000)
    assert.equal(c.tap(), 'confirmed')
    assert.equal(confirmed, 1)
    assert.equal(c.armed, false)
    assert.equal(t.size, 0)
    assert.deepEqual(states, [true, false])
  })

  it('disarms by itself after the timeout', () => {
    const t = fakeTimers()
    let confirmed = 0
    const c = createTapConfirm({ onConfirm: () => confirmed++, timers: t.timers, ms: 50 })
    c.tap()
    t.fire()
    assert.equal(c.armed, false)
    assert.equal(c.tap(), 'armed')
    assert.equal(confirmed, 0)
  })

  it('reset disarms without confirming', () => {
    const t = fakeTimers()
    let confirmed = 0
    const c = createTapConfirm({ onConfirm: () => confirmed++, timers: t.timers })
    c.tap()
    c.reset()
    assert.equal(c.armed, false)
    assert.equal(t.size, 0)
    assert.equal(confirmed, 0)
  })
})

describe('permissionStartsExpanded', () => {
  it('expands for a diff or a long command', () => {
    assert.equal(permissionStartsExpanded({ hasDiff: true, command: '' }), true)
    assert.equal(permissionStartsExpanded({ hasDiff: false, command: 'ls' }), false)
    assert.equal(permissionStartsExpanded({ hasDiff: false, command: 'x'.repeat(121) }), true)
    assert.equal(permissionStartsExpanded({ hasDiff: false, command: 'a\nb\nc\nd' }), true)
  })
})

describe('splitFilePath', () => {
  it('leads with the name, keeps the folder relative to cwd', () => {
    assert.deepEqual(splitFilePath('/w/devdy/src/a/B.vue', '/w/devdy'), { name: 'B.vue', dir: 'src/a/' })
    assert.deepEqual(splitFilePath('/w/devdy/src/a/B.vue', '/w/devdy/'), { name: 'B.vue', dir: 'src/a/' })
    assert.deepEqual(splitFilePath('/etc/hosts', '/w/devdy'), { name: 'hosts', dir: '/etc/' })
    assert.deepEqual(splitFilePath('README.md'), { name: 'README.md', dir: '' })
  })
})

describe('foldedChips', () => {
  it('lists only what has something to say, in a stable order', () => {
    assert.deepEqual(foldedChips({ attentionCount: 0, statusTone: null, changedFiles: 0 }), [])
    assert.deepEqual(foldedChips({ attentionCount: 1, statusTone: 'warning', changedFiles: 4 }), [
      { kind: 'attention', count: 1 },
      { kind: 'status', tone: 'warning' },
      { kind: 'files', count: 4 },
    ])
  })
})

describe('editNeedsConfirm', () => {
  it('asks only when a different draft would be lost', () => {
    assert.equal(editNeedsConfirm('', 'old'), false)
    assert.equal(editNeedsConfirm('  ', 'old'), false)
    assert.equal(editNeedsConfirm('old', 'old'), false)
    assert.equal(editNeedsConfirm('draft', 'old'), true)
  })
})

describe('foldedStatusTone', () => {
  it('reports a strip alert, never the connection (the reconnect bar does)', () => {
    const base = { notice: null, pendingElsewhere: 0, decodeErrors: 0 }
    assert.equal(foldedStatusTone(base), null)
    assert.equal(foldedStatusTone({ ...base, notice: 'x' }), 'warning')
    assert.equal(foldedStatusTone({ ...base, pendingElsewhere: 2 }), 'warning')
    assert.equal(foldedStatusTone({ ...base, decodeErrors: 1 }), 'warning')
  })
})

describe('createLongPressGuard', () => {
  it("swallows only the long-press's own click", () => {
    const g = createLongPressGuard(700)
    assert.equal(g.takeClick(0), false, 'a plain tap')
    g.fired()
    g.released(1000)
    assert.equal(g.takeClick(1010), true, 'the release after the long-press')
    assert.equal(g.takeClick(1020), false, 'only once')
  })

  it('lets a later tap through when the release never clicked', () => {
    const g = createLongPressGuard(700)
    g.fired()
    g.released(1000) // released off the button: no click followed
    assert.equal(g.takeClick(5000), false)
  })

  it('a cancelled press or a press on the other button clears it', () => {
    const g = createLongPressGuard(700)
    g.fired()
    g.reset()
    assert.equal(g.takeClick(10), false)
  })
})
