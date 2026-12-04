// Unit tests for lib/remoteTodoLateness.ts (web Todos lateness from wire todos).
// Run: node --test src/lib/__tests__/remoteTodoLateness.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { effectiveDue, remoteLatenessById } from '../remoteTodoLateness.ts'
import { groupLateness } from '../focusRadar.ts'

// Saturday 2026-11-07 10:00 local time.
const NOW = new Date(2026, 10, 7, 10, 0).getTime()

const todo = (id, extra = {}) => ({ id, text: id, done: false, created_at: '2026-11-01T00:00:00Z', ...extra })

test('effectiveDue prefers the Host moment, else the deadline at its time or the end of work', () => {
  assert.equal(effectiveDue(todo('a', { due_date: '2026-11-07', effective_due: 'X' })), 'X')
  assert.equal(effectiveDue(todo('a')), null)
  assert.equal(effectiveDue(todo('a', { due_date: 'garbage' })), null)
  assert.equal(
    effectiveDue(todo('a', { due_date: '2026-11-07', due_time: '09:30' })),
    new Date(2026, 10, 7, 9, 30).toISOString(),
  )
  assert.equal(effectiveDue(todo('a', { due_date: '2026-11-07' })), new Date(2026, 10, 7, 18, 0).toISOString())
  assert.equal(effectiveDue(todo('a', { due_date: '2026-11-07' }), '17:00'), new Date(2026, 10, 7, 17, 0).toISOString())
})

test('classifies like the desktop: late, today, soon, waiting, none; done ones are absent', () => {
  const late = remoteLatenessById(
    [
      todo('past', { due_date: '2026-11-04' }),
      todo('today', { due_date: '2026-11-07' }),
      todo('soon', { due_date: '2026-11-10' }),
      todo('later', { due_date: '2026-12-30' }),
      todo('none'),
      todo('wait', { due_date: '2026-11-01', status: 'waiting' }),
      todo('done', { due_date: '2026-11-01', done: true }),
    ],
    NOW,
  )
  assert.equal(late.past.radar, 'overdue')
  assert.equal(late.past.daysLeft, -3)
  assert.equal(late.today.radar, 'today')
  assert.equal(late.soon.radar, 'due-soon')
  assert.equal(late.later.radar, 'later')
  assert.equal(late.none.radar, 'no-due')
  assert.equal(late.wait.radar, 'waiting')
  assert.equal(late.done, undefined)
})

test('a due time already past today makes it overdue (the due chip turns red)', () => {
  const late = remoteLatenessById(
    [
      todo('morning', { due_date: '2026-11-07', due_time: '09:00' }),
      todo('evening', { due_date: '2026-11-07', due_time: '20:00' }),
      // The Host's moment wins over the browser clock.
      todo('host', { due_date: '2026-11-07', effective_due: new Date(2026, 10, 7, 9, 59).toISOString() }),
    ],
    NOW,
  )
  assert.equal(late.morning.radar, 'overdue')
  assert.equal(late.evening.radar, 'today')
  assert.equal(late.host.radar, 'overdue')
})

test('per-group late counts and the worst lateness', () => {
  const late = remoteLatenessById(
    [todo('a', { due_date: '2026-11-01' }), todo('b', { due_date: '2026-11-05' }), todo('c')],
    NOW,
  )
  assert.deepEqual(groupLateness(['a', 'b', 'c'].map((id) => late[id])), { overdue: 2, worstLateDays: 6 })
})
