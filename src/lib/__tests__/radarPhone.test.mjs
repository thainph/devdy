// Unit tests for lib/radarPhone.ts
// Run: node --test src/lib/__tests__/radarPhone.test.mjs
import { test } from 'node:test'
import assert from 'node:assert/strict'
import {
  extractAllIssues,
  extractProjectMilestones,
  parseDoneRules,
  parsePhoneThresholds,
  classifySnapshots,
  buildAllMilestoneViews,
  countByStatus,
  totalActiveCount,
  countGroupsByStatus,
  buildGroups,
} from '../radarPhone.ts'
import { DEFAULT_THRESHOLDS } from '../deliveryRadar.ts'

// PhoneSnapshotWire is structurally: { projectId, board, savedAt }.

// ── Fixtures ─────────────────────────────────────────────────────────────────

const NOW = new Date(2026, 10, 15, 10, 0).getTime()
const FUTURE = '2026-12-01'
const PAST = '2026-11-01'

function makeIssue(overrides = {}) {
  return {
    repo: 'web',
    number: 1,
    title: 'Issue',
    htmlUrl: 'https://example.test/issues/1',
    updatedAt: new Date(NOW - 1000 * 60 * 60).toISOString(),
    assignees: ['alice'],
    startDate: null,
    deadline: null,
    status: 'In Progress',
    statusColor: 'BLUE',
    state: 'open',
    ...overrides,
  }
}

function makeSnapshot(projectId, issues, milestones) {
  return {
    projectId,
    board: {
      milestones: milestones ?? [
        { title: 'v1.0', dueOn: FUTURE, openCount: issues.length, closedCount: 0, issues },
      ],
    },
    savedAt: NOW,
  }
}

const PROJECT_NAMES = { proj1: 'Project One', proj2: 'Project Two' }

// ── extractAllIssues ──────────────────────────────────────────────────────────

test('extractAllIssues: flattens issues from all snapshots', () => {
  const snap1 = makeSnapshot('proj1', [makeIssue({ number: 1 }), makeIssue({ number: 2 })])
  const snap2 = makeSnapshot('proj2', [makeIssue({ number: 3 })])
  const issues = extractAllIssues([snap1, snap2], PROJECT_NAMES)
  assert.equal(issues.length, 3)
  assert.ok(issues.every((i) => i.projectId))
  assert.equal(issues.filter((i) => i.projectId === 'proj1').length, 2)
  assert.equal(issues.find((i) => i.number === 3)?.projectName, 'Project Two')
})

test('extractAllIssues: uses projectId as name fallback', () => {
  const snap = makeSnapshot('unknown-proj', [makeIssue()])
  const issues = extractAllIssues([snap], {})
  assert.equal(issues[0].projectName, 'unknown-proj')
})

test('extractAllIssues: skips snapshots with unparseable board', () => {
  const bad = { projectId: 'x', board: 'not-an-object', savedAt: NOW }
  const good = makeSnapshot('proj1', [makeIssue()])
  const issues = extractAllIssues([bad, good], PROJECT_NAMES)
  assert.equal(issues.length, 1)
})

test('extractAllIssues: empty when no snapshots', () => {
  assert.deepEqual(extractAllIssues([], {}), [])
})

// ── extractProjectMilestones ──────────────────────────────────────────────────

test('extractProjectMilestones: returns one entry per snapshot', () => {
  const snap1 = makeSnapshot('proj1', [makeIssue()])
  const snap2 = makeSnapshot('proj2', [makeIssue({ number: 2 })])
  const result = extractProjectMilestones([snap1, snap2], PROJECT_NAMES)
  assert.equal(result.length, 2)
  assert.equal(result[0].projectId, 'proj1')
  assert.equal(result[0].projectName, 'Project One')
  assert.ok(Array.isArray(result[0].milestones))
})

// ── parseDoneRules ────────────────────────────────────────────────────────────

test('parseDoneRules: parses full settings', () => {
  const raw = {
    stages: { 'In Review': 'qa', Done: 'done' },
    testers: ['bob'],
    hidden: ['bot'],
    hideUnassigned: true,
  }
  const rules = parseDoneRules(raw)
  assert.deepEqual(rules.stages, { 'In Review': 'qa', Done: 'done' })
  assert.deepEqual(rules.testers, ['bob'])
  assert.deepEqual(rules.hidden, ['bot'])
  assert.equal(rules.hideUnassigned, true)
})

test('parseDoneRules: returns empty object for null/undefined/non-object', () => {
  assert.deepEqual(parseDoneRules(null), {})
  assert.deepEqual(parseDoneRules(undefined), {})
  assert.deepEqual(parseDoneRules('string'), {})
  assert.deepEqual(parseDoneRules(42), {})
})

test('parseDoneRules: ignores non-array testers/hidden', () => {
  const rules = parseDoneRules({ testers: 'alice', hidden: 123 })
  assert.equal(rules.testers, undefined)
  assert.equal(rules.hidden, undefined)
})

test('parseDoneRules: filters non-string entries in arrays', () => {
  const rules = parseDoneRules({ testers: ['alice', 42, null, 'bob'] })
  assert.deepEqual(rules.testers, ['alice', 'bob'])
})

// ── parsePhoneThresholds ──────────────────────────────────────────────────────

test('parsePhoneThresholds: parses all threshold keys', () => {
  const th = parsePhoneThresholds({ dueSoonDays: 5, staleDays: 10, milestoneLagPct: 25 })
  assert.equal(th.dueSoonDays, 5)
  assert.equal(th.staleDays, 10)
  assert.equal(th.milestoneLagPct, 25)
})

test('parsePhoneThresholds: falls back to defaults for missing keys', () => {
  const th = parsePhoneThresholds({ dueSoonDays: 7 })
  assert.equal(th.dueSoonDays, 7)
  assert.equal(th.staleDays, DEFAULT_THRESHOLDS.staleDays)
  assert.equal(th.milestoneLagPct, DEFAULT_THRESHOLDS.milestoneLagPct)
})

test('parsePhoneThresholds: returns defaults for null/undefined', () => {
  assert.deepEqual(parsePhoneThresholds(null), DEFAULT_THRESHOLDS)
  assert.deepEqual(parsePhoneThresholds(undefined), DEFAULT_THRESHOLDS)
})

test('parsePhoneThresholds: returns defaults for non-object', () => {
  assert.deepEqual(parsePhoneThresholds('bad'), DEFAULT_THRESHOLDS)
})

// ── classifySnapshots ─────────────────────────────────────────────────────────

test('classifySnapshots: classifies overdue issues', () => {
  const snap = makeSnapshot('proj1', [makeIssue({ deadline: PAST })])
  const classified = classifySnapshots([snap], PROJECT_NAMES, NOW, DEFAULT_THRESHOLDS, {})
  assert.equal(classified.length, 1)
  assert.equal(classified[0].radar, 'overdue')
})

test('classifySnapshots: classifies on-track issues', () => {
  const snap = makeSnapshot('proj1', [makeIssue({ deadline: FUTURE })])
  const classified = classifySnapshots([snap], PROJECT_NAMES, NOW, DEFAULT_THRESHOLDS, {})
  assert.equal(classified.length, 1)
  assert.equal(classified[0].radar, 'on-track')
})

test('classifySnapshots: respects hidden rules', () => {
  const snap = makeSnapshot('proj1', [makeIssue({ assignees: ['bot'] })])
  const classified = classifySnapshots([snap], PROJECT_NAMES, NOW, DEFAULT_THRESHOLDS, { hidden: ['bot'] })
  assert.equal(classified.length, 0)
})

// ── buildAllMilestoneViews ────────────────────────────────────────────────────

test('buildAllMilestoneViews: returns views for each milestone', () => {
  const snap = makeSnapshot('proj1', [makeIssue()])
  const views = buildAllMilestoneViews([snap], PROJECT_NAMES, NOW, DEFAULT_THRESHOLDS, {})
  assert.ok(views.length >= 1)
  assert.ok(views[0].title)
  assert.ok('health' in views[0])
})

// ── countByStatus ─────────────────────────────────────────────────────────────

test('countByStatus: counts each status correctly', () => {
  const snap = makeSnapshot('proj1', [
    makeIssue({ number: 1, deadline: PAST }),
    makeIssue({ number: 2, deadline: FUTURE }),
  ])
  const classified = classifySnapshots([snap], PROJECT_NAMES, NOW, DEFAULT_THRESHOLDS, {})
  const counts = countByStatus(classified)
  assert.equal(counts.overdue, 1)
  assert.equal(counts['on-track'], 1)
})

// ── totalActiveCount ──────────────────────────────────────────────────────────

test('totalActiveCount: sums all statuses', () => {
  const counts = { overdue: 2, 'due-soon': 1, 'not-started': 0, stale: 0, 'no-deadline': 3, 'on-track': 1 }
  assert.equal(totalActiveCount(counts), 7)
})

// ── countGroupsByStatus ───────────────────────────────────────────────────────

test('countGroupsByStatus: counts groups with that status', () => {
  const snap = makeSnapshot('proj1', [
    makeIssue({ number: 1, assignees: ['alice'], deadline: PAST }),
    makeIssue({ number: 2, assignees: ['bob'], deadline: FUTURE }),
  ])
  const classified = classifySnapshots([snap], PROJECT_NAMES, NOW, DEFAULT_THRESHOLDS, {})
  const groups = buildGroups(classified, 'person')
  const overdueGroups = countGroupsByStatus(groups, 'overdue')
  assert.equal(overdueGroups, 1)
})
