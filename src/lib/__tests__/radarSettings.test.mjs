// Unit tests for lib/radarSettings.ts (the radar settings dialogs' data).
// Run: node --test src/lib/__tests__/radarSettings.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  assigneesOf, normalizeStages, normalizeTesters, radarMembers, roleIn, savedSettings, statusOptionsOf, withHidden,
} from '../radarSettings.ts'

const issue = (assignees, status = null, statusColor = null) => ({ assignees, status, statusColor })
const boards = {
  a: { milestones: [{ issues: [issue(['Bob'], 'In Review', 'BLUE'), issue(['eve', 'bob'], 'Todo')] }], statusOptions: [{ name: 'Todo', color: 'GRAY' }, 'Done'] },
  b: { milestones: [{ issues: [issue([], 'todo')] }] },
}

test('assignees merge case-insensitively, sorted', () => {
  assert.deepEqual(assigneesOf(boards, ['a', 'b', 'missing']), ['bob', 'eve'])
})

test('status options merge by name across boards, with issue counts', () => {
  const opts = statusOptionsOf(boards, ['a', 'b'])
  assert.deepEqual(opts.map((o) => [o.name, o.color, o.count, o.projectIds]), [
    ['Todo', 'GRAY', 2, ['a', 'b']],
    ['Done', null, 0, ['a']],
    ['In Review', 'BLUE', 1, ['a']],
  ])
})

test('saved settings split the hidden list like the app DB keeps it', () => {
  const s = savedSettings({ dueSoonDays: 3, staleDays: 7, milestoneLagPct: 15 }, { done: 'done' }, ['qa'], ['bob', null])
  assert.deepEqual(s.hidden, ['bob'])
  assert.equal(s.hideUnassigned, true)
})

test('hide / follow, stages and testers normalise like the desktop store', () => {
  assert.deepEqual(withHidden(['bob'], 'Eve', true), ['bob', 'eve'])
  assert.deepEqual(withHidden(['bob', null], null, false), ['bob'])
  assert.deepEqual(normalizeStages({ ' In Review ': 'qa' }), { 'in review': 'qa' })
  assert.deepEqual(normalizeTesters(['Bob', 'bob', 'Al']), ['al', 'bob'])
  assert.equal(roleIn(['bob'], 'BOB'), 'tester')
  assert.equal(roleIn(['bob'], 'eve'), 'dev')
})

test('members: people in scope with open counts, plus anyone hidden', () => {
  const m = radarMembers(
    [{ assignees: ['Bob'], activeAssignees: ['Bob'] }, { assignees: [], activeAssignees: [] }],
    ['Bob', 'Eve'],
    ['zed', null],
  )
  assert.deepEqual(m, { people: [{ login: 'Bob', count: 1 }, { login: 'Eve', count: 0 }, { login: 'zed', count: 0 }], unassigned: 1 })
})
