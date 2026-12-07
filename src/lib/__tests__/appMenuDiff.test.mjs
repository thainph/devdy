// Unit tests for lib/appMenuDiff.ts (patch the native menu in place vs reinstall it).
// Run: node --test src/lib/__tests__/appMenuDiff.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { diffMenuSpec } from '../appMenuDiff.ts'

function spec({ list = 'Hide List', listEnabled = true, stop = false, edit = 'Edit' } = {}) {
  return {
    submenus: [
      {
        label: edit,
        items: [{ kind: 'predefined', role: 'copy', label: 'Copy' }],
      },
      {
        label: 'View',
        items: [
          { kind: 'item', id: 'view.toggleList', label: list, accelerator: 'CmdOrCtrl+B', enabled: listEnabled },
          { kind: 'separator' },
          { kind: 'submenu', label: 'Session', items: [{ kind: 'item', id: 'session.stop', label: 'Stop', enabled: stop }] },
        ],
      },
      { label: 'Window', items: [{ kind: 'windowList' }] },
    ],
  }
}

test('first menu is installed', () => {
  assert.deepEqual(diffMenuSpec(null, spec()), { kind: 'install' })
})

test('identical spec needs nothing', () => {
  assert.deepEqual(diffMenuSpec(spec(), spec()), { kind: 'none' })
})

test('labels and enabled states are patched in place, nested ones too', () => {
  assert.deepEqual(diffMenuSpec(spec(), spec({ list: 'Show List', stop: true })), {
    kind: 'update',
    updates: [
      { id: 'view.toggleList', label: 'Show List' },
      { id: 'session.stop', enabled: true },
    ],
  })
})

test('a missing enabled counts as enabled', () => {
  const prev = spec()
  delete prev.submenus[1].items[0].enabled
  assert.deepEqual(diffMenuSpec(prev, spec()), { kind: 'none' })
  assert.deepEqual(diffMenuSpec(prev, spec({ listEnabled: false })), {
    kind: 'update',
    updates: [{ id: 'view.toggleList', enabled: false }],
  })
})

test('a submenu or OS-item label change (language) reinstalls', () => {
  assert.deepEqual(diffMenuSpec(spec(), spec({ edit: 'Sửa' })), { kind: 'install' })
  const next = spec()
  next.submenus[0].items[0].label = 'Sao chép'
  assert.deepEqual(diffMenuSpec(spec(), next), { kind: 'install' })
})

test('added or removed items reinstall', () => {
  const next = spec()
  next.submenus[1].items.push({ kind: 'item', id: 'x', label: 'X' })
  assert.deepEqual(diffMenuSpec(spec(), next), { kind: 'install' })
})
