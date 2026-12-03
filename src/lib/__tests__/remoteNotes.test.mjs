// Unit tests for lib/remoteNotes.ts (Remote Controller Notes filter).
// Run: node --test src/lib/__tests__/remoteNotes.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import { noteAgeCounts, notesIn } from '../remoteNotes.ts'

const NOW = Date.parse('2026-12-03T12:00:00Z')
const DAY = 24 * 60 * 60 * 1000
const note = (id, daysAgo) => ({ id, updated_at: new Date(NOW - daysAgo * DAY).toISOString() })

test('notesIn: by last edit, Host order kept, bad times under All only', () => {
  const list = [note('a', 0.5), note('b', 6.9), note('c', 8), note('d', 29), note('e', 45), { id: 'x', updated_at: 'junk' }]
  assert.deepEqual(notesIn(list, 'week', NOW).map((n) => n.id), ['a', 'b'])
  assert.deepEqual(notesIn(list, 'month', NOW).map((n) => n.id), ['a', 'b', 'c', 'd'])
  assert.deepEqual(notesIn(list, 'all', NOW).map((n) => n.id), ['a', 'b', 'c', 'd', 'e', 'x'])
  assert.deepEqual(noteAgeCounts(list, NOW), { week: 2, month: 4, all: 6 })
})
