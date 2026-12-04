// Unit tests for lib/shortcutsWeb.ts (the web client's ⌘ → ⌥ remaps).
// Run: node --test src/lib/__tests__/shortcutsWeb.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { SHORTCUT_GROUPS } from '../shortcuts.ts'
import { isWebReserved, matchWebShortcut, webShortcut, webShortcutApplies, webShortcutGroups } from '../shortcutsWeb.ts'

const key = (code, mods = {}, k) => ({
  code,
  key: k ?? (code.startsWith('Key') ? code.slice(3).toLowerCase() : code.startsWith('Digit') ? code.slice(5) : code),
  metaKey: false,
  ctrlKey: false,
  altKey: false,
  shiftKey: false,
  ...mods,
})

test('every remap names a real shortcut and moves a reserved key off ⌘', () => {
  const byId = new Map(SHORTCUT_GROUPS.flatMap((g) => g.items).map((s) => [s.id, s]))
  for (const g of webShortcutGroups()) {
    for (const row of g.items) {
      const desktop = byId.get(row.id)
      assert.ok(desktop, row.id)
      const reserved = desktop.keys.some((k) => isWebReserved(k))
      if (row.web.kind === 'same') assert.equal(reserved, false, `${row.id} keeps a browser key`)
      if (row.web.kind === 'remap') {
        assert.ok(reserved, `${row.id} is remapped without need`)
        for (const k of row.web.keys) {
          assert.equal(isWebReserved(k), false)
          assert.ok(k.includes('Alt'), `${row.id} remaps to ⌥`)
        }
      }
    }
  }
})

test('the page keeps ⌘K, ⌘P, ⌘\\, ⌘B, ⌘., ⌃⌘S', () => {
  for (const id of ['palette', 'quickOpen', 'split', 'toggleList', 'focus', 'toggleSidebar', 'newTodo', 'stopRun']) {
    assert.deepEqual(webShortcut(id), { kind: 'same' }, id)
  }
  assert.deepEqual(webShortcut('quit'), { kind: 'none' })
  assert.deepEqual(webShortcut('closeWindow'), { kind: 'none' })
  assert.deepEqual(webShortcut('zoom'), { kind: 'browser' })
  assert.deepEqual(webShortcut('newSession').keys, [['Alt', 'N']])
})

test('Mac: ⌘ keys the page owns', () => {
  assert.deepEqual(matchWebShortcut(key('KeyK', { metaKey: true }), true), { cmd: 'palette' })
  assert.deepEqual(matchWebShortcut(key('KeyP', { metaKey: true }), true), { cmd: 'quickOpen' })
  assert.deepEqual(matchWebShortcut(key('Backslash', { metaKey: true }, '\\'), true), { cmd: 'toggleSplit' })
  assert.deepEqual(matchWebShortcut(key('Slash', { metaKey: true }, '/'), true), { cmd: 'shortcuts' })
  assert.deepEqual(matchWebShortcut(key('KeyB', { metaKey: true }), true), { cmd: 'toggleList' })
  assert.deepEqual(matchWebShortcut(key('Period', { metaKey: true }, '.'), true), { cmd: 'toggleFocus' })
  assert.deepEqual(matchWebShortcut(key('KeyS', { metaKey: true, ctrlKey: true }), true), { cmd: 'toggleSidebar' })
  assert.deepEqual(matchWebShortcut(key('KeyN', { metaKey: true, altKey: true }, '˜'), true), { cmd: 'newTodo' })
})

test('Mac: the ⌥ remaps match by code (⌥1 types ¡)', () => {
  assert.deepEqual(matchWebShortcut(key('Digit1', { altKey: true }, '¡'), true), { cmd: 'gotoTab', n: 1 })
  assert.deepEqual(matchWebShortcut(key('Digit9', { altKey: true }, 'ª'), true), { cmd: 'gotoTab', n: 9 })
  assert.deepEqual(matchWebShortcut(key('Comma', { altKey: true }, '≤'), true), { cmd: 'settings' })
  assert.deepEqual(matchWebShortcut(key('KeyN', { altKey: true }, '˜'), true), { cmd: 'newSession' })
  assert.deepEqual(matchWebShortcut(key('BracketLeft', { altKey: true, shiftKey: true }, '”'), true), {
    cmd: 'tabOffset',
    delta: -1,
  })
  assert.deepEqual(matchWebShortcut(key('BracketRight', { altKey: true, shiftKey: true }, '’'), true), {
    cmd: 'tabOffset',
    delta: 1,
  })
  assert.deepEqual(matchWebShortcut(key('KeyW', { altKey: true, shiftKey: true }, '„'), true), { cmd: 'closeTab' })
})

test('the browser keeps its own keys', () => {
  for (const k of [
    key('Digit1', { metaKey: true }),
    key('KeyN', { metaKey: true }),
    key('KeyW', { metaKey: true }),
    key('KeyW', { metaKey: true, shiftKey: true }),
    key('Comma', { metaKey: true }, ','),
    key('KeyK', { metaKey: true, shiftKey: true }),
    key('KeyK', {}),
    key('KeyK', { ctrlKey: true }),
  ]) {
    assert.equal(matchWebShortcut(k, true), null, JSON.stringify(k))
  }
  assert.equal(matchWebShortcut({ ...key('KeyK', { metaKey: true }), isComposing: true }, true), null)
})

test('Windows / Linux: Ctrl is Mod, the sidebar is Ctrl+Alt+S', () => {
  assert.deepEqual(matchWebShortcut(key('KeyK', { ctrlKey: true }), false), { cmd: 'palette' })
  assert.deepEqual(matchWebShortcut(key('KeyS', { ctrlKey: true, altKey: true }), false), { cmd: 'toggleSidebar' })
  assert.deepEqual(matchWebShortcut(key('Digit3', { altKey: true }), false), { cmd: 'gotoTab', n: 3 })
  assert.equal(matchWebShortcut(key('KeyK', { metaKey: true }), false), null)
})

test('reserved detection', () => {
  assert.equal(isWebReserved(['Mod', '1…8']), true)
  assert.equal(isWebReserved(['Mod', 'Shift', '[']), true)
  assert.equal(isWebReserved(['Mod', 'K']), false)
  assert.equal(isWebReserved(['Mod', 'Alt', 'N']), false)
  assert.equal(isWebReserved(['Ctrl', 'Mod', 'S']), false)
  assert.equal(isWebReserved(['Alt', 'N']), false)
  assert.equal(isWebReserved(['Esc']), false)
})

test('AltGr (reported as Ctrl+Alt) types, it is never a shortcut', () => {
  assert.equal(matchWebShortcut(key('KeyS', { ctrlKey: true, altKey: true, altGraph: true }, 'ś'), false), null)
  assert.equal(matchWebShortcut(key('KeyN', { ctrlKey: true, altKey: true, altGraph: true }, 'ń'), false), null)
  assert.equal(matchWebShortcut(key('Digit1', { altKey: true, altGraph: true }, '¹'), false), null)
})

test('⌥-only commands wait while typing or behind a dialog; ⌘ ones do not', () => {
  const free = { typing: false, dialogOpen: false }
  const typing = { typing: true, dialogOpen: false }
  const dialog = { typing: false, dialogOpen: true }
  for (const c of [{ cmd: 'gotoTab', n: 1 }, { cmd: 'tabOffset', delta: 1 }, { cmd: 'closeTab' }, { cmd: 'settings' }, { cmd: 'newSession' }]) {
    assert.equal(webShortcutApplies(c, free), true, c.cmd)
    assert.equal(webShortcutApplies(c, typing), false, c.cmd)
    assert.equal(webShortcutApplies(c, dialog), false, c.cmd)
  }
  for (const c of [{ cmd: 'palette' }, { cmd: 'quickOpen' }, { cmd: 'toggleSplit' }, { cmd: 'newTodo' }]) {
    assert.equal(webShortcutApplies(c, typing), true, c.cmd)
    assert.equal(webShortcutApplies(c, dialog), true, c.cmd)
  }
})
