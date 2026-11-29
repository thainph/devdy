// Unit tests for lib/trayModel.ts (menu-bar dropdown helpers).
// Run: node --test src/lib/__tests__/trayModel.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  activePause,
  clockTime,
  hoursMinutes,
  nextEventToday,
  pauseUntil,
  recentProjects,
} from '../trayModel.ts'

// Saturday 2026-11-07 10:00 local time.
const NOW = new Date(2026, 10, 7, 10, 0).getTime()
const at = (h, m = 0, day = 7) => new Date(2026, 10, day, h, m).toISOString()

test('recentProjects: most recently used first, then sidebar order, capped', () => {
  const p = (id, last_used_at, position) => ({ id, last_used_at, position })
  const list = [p('a', null, 0), p('b', '2026-11-01T00:00:00Z', 1), p('c', '2026-11-05T00:00:00Z', 2), p('d', null, 3)]
  assert.deepEqual(recentProjects(list).map((x) => x.id), ['c', 'b', 'a', 'd'])
  assert.deepEqual(recentProjects(list, 2).map((x) => x.id), ['c', 'b'])
})

test('nextEventToday picks the soonest timed event still ahead today', () => {
  const ev = (id, start, all_day = false) => ({ id, title: id, start, all_day })
  const events = [
    ev('past', at(9)),
    ev('allday', '2026-11-07', true),
    ev('later', at(15)),
    ev('soon', at(10, 25)),
    ev('tomorrow', at(9, 0, 8)),
  ]
  const next = nextEventToday(events, NOW)
  assert.equal(next.event.id, 'soon')
  assert.equal(next.minutes, 25)
  assert.equal(nextEventToday([ev('tomorrow', at(9, 0, 8))], NOW), null)
  assert.equal(nextEventToday([], NOW), null)
})

test('hoursMinutes and clockTime', () => {
  assert.deepEqual(hoursMinutes(25), { h: 0, m: 25 })
  assert.deepEqual(hoursMinutes(80), { h: 1, m: 20 })
  assert.deepEqual(hoursMinutes(-3), { h: 0, m: 0 })
  assert.equal(clockTime(new Date(2026, 10, 7, 9, 5)), '09:05')
})

test('pauseUntil: an hour, or the next 08:00', () => {
  assert.equal(pauseUntil('hour', NOW), NOW + 3_600_000)
  assert.equal(pauseUntil('morning', NOW), new Date(2026, 10, 8, 8, 0).getTime())
  const early = new Date(2026, 10, 7, 2, 0).getTime()
  assert.equal(pauseUntil('morning', early), new Date(2026, 10, 7, 8, 0).getTime())
})

test('activePause only for a deadline still ahead', () => {
  assert.equal(activePause('', NOW), null)
  assert.equal(activePause(undefined, NOW), null)
  assert.equal(activePause(String(NOW - 1), NOW), null)
  assert.equal(activePause(String(NOW + 1000), NOW), NOW + 1000)
})
