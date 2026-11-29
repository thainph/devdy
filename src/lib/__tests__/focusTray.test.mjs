// Unit tests for lib/focusTray.ts (tray badge + Todos row counts) and the
// reminder-kind helper of lib/focus.ts.
// Run: node --test src/lib/__tests__/focusTray.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { trayBadge, trayTodoCounts } from '../focusTray.ts'
import { NOTIFY_KINDS, notifyKindsOf } from '../focus.ts'

test('trayBadge shows the running count, or ⚠N while sessions wait', () => {
  assert.equal(trayBadge(0), '')
  assert.equal(trayBadge(2), '2')
  assert.equal(trayBadge(2, 0), '2')
  assert.equal(trayBadge(3, 1), '⚠1')
  assert.equal(trayBadge(0, 2), '⚠2')
})

// Saturday 2026-11-07 10:00 local time.
const NOW = new Date(2026, 10, 7, 10, 0).getTime()
function todo(due_date, extra = {}) {
  return {
    todo: { id: due_date ?? 'none', text: 't', done: false, project_id: null, due_date, due_time: null, status: 'todo', source_ref: null },
    bucket: 'today',
    score: 0,
    effective_due: due_date ? new Date(`${due_date}T18:00:00`).toISOString() : null,
    ...extra,
  }
}

test('trayTodoCounts counts overdue and due-today open todos', () => {
  const items = [
    todo('2026-11-05'),
    todo('2026-11-06'),
    todo('2026-11-07'),
    todo('2026-11-09'),
    todo(null),
    todo('2026-11-07', { bucket: 'done' }),
  ]
  assert.deepEqual(trayTodoCounts(items, NOW), { overdue: 2, today: 1 })
  assert.deepEqual(trayTodoCounts([], NOW), { overdue: 0, today: 0 })
})

test('notifyKindsOf defaults every kind on and keeps explicit offs', () => {
  const all = notifyKindsOf({})
  assert.deepEqual(Object.keys(all), [...NOTIFY_KINDS])
  assert.ok(Object.values(all).every(Boolean))
  const some = notifyKindsOf({ morning: false, overdue: true })
  assert.equal(some.morning, false)
  assert.equal(some.overdue, true)
  assert.equal(notifyKindsOf(null).remind, true)
})
