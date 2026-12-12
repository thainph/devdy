// Unit tests for lib/remoteProjectGroups.ts (the phone lists grouped by project).
// Run: node --test src/lib/__tests__/remoteProjectGroups.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  NO_PROJECT_GROUP_KEY,
  groupByProject,
  groupMentionsByProject,
  groupPrsByProject,
} from '../remoteProjectGroups.ts'

const PROJECTS = [
  { id: 'b', name: 'beta' },
  { id: 'a', name: 'alpha' },
  { id: 'c', name: 'gamma' },
]

test('groups in the host project order, items of no project last, empty projects left out', () => {
  const items = [
    { id: 1, p: 'a' },
    { id: 2, p: null },
    { id: 3, p: 'b' },
    { id: 4, p: 'a' },
  ]
  const groups = groupByProject(items, (i) => i.p, PROJECTS)
  assert.deepEqual(groups.map((g) => g.key), ['project:b', 'project:a', NO_PROJECT_GROUP_KEY])
  assert.deepEqual(groups[1].items.map((i) => i.id), [1, 4])
  assert.equal(groups[1].label, 'alpha')
  assert.equal(groups[2].kind, 'none')
  assert.equal(groups[2].projectId, null)
})

test('a project the list lacks still gets a group, named by its items', () => {
  const groups = groupByProject([{ p: 'x', n: 'old host' }, { p: 'y' }], (i) => i.p, PROJECTS, (i) => i.n)
  assert.deepEqual(groups.map((g) => [g.key, g.label]), [['project:x', 'old host'], ['project:y', 'y']])
})

function pr(extra) {
  return {
    updated_at: '2026-10-01T00:00:00Z',
    author_is_bot: false,
    mapped: true,
    project_id: 'a',
    project_name: 'alpha',
    existing_run_id: null,
    owner: 'acme',
    repo: 'web',
    author_login: 'alice',
    ...extra,
  }
}

test('PRs: the desktop project grouping, then repos not in devdy, then Bots (collapsed)', () => {
  const groups = groupPrsByProject(
    [
      pr({ key: 1, updated_at: '2026-10-01T00:00:00Z' }),
      pr({ key: 2, project_id: 'b', project_name: 'beta', updated_at: '2026-10-03T00:00:00Z', existing_run_id: 'r' }),
      pr({ key: 3, mapped: false, project_id: null, project_name: null }),
      pr({ key: 4, author_is_bot: true }),
      pr({ key: 5, updated_at: '2026-10-02T00:00:00Z' }),
    ],
    false,
  )
  assert.deepEqual(groups.map((g) => g.kind), ['project', 'project', 'unmapped', 'bots'])
  assert.deepEqual(groups.map((g) => g.projectId), ['b', 'a', null, null])
  assert.deepEqual(groups[1].items.map((i) => i.key), [5, 1])
  // Reviewed (a session exists) PRs are not counted as to do.
  assert.deepEqual(groups.map((g) => g.unreviewedCount), [0, 2, 0, 1])
  assert.deepEqual(groups.map((g) => g.collapsedByDefault), [false, false, false, true])
  assert.equal(groupPrsByProject([pr({ author_is_bot: true })], true).length, 0)
})

test('mentions: by project, repos not in devdy last', () => {
  const groups = groupMentionsByProject([
    { key: 1, project_id: null, project_name: null },
    { key: 2, project_id: 'a', project_name: 'alpha' },
    { key: 3, project_id: 'a', project_name: 'alpha' },
  ])
  assert.deepEqual(groups.map((g) => [g.key, g.kind, g.items.length]), [
    ['project:a', 'project', 2],
    ['project:__unmapped__', 'unmapped', 1],
  ])
  assert.equal(groups[0].projectId, 'a')
})
