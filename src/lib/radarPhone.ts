/**
 * Phone-side glue for the Delivery Radar.
 *
 * Adapts wire-protocol snapshots into the shapes that RadarView needs, using
 * the existing pure functions in deliveryRadar.ts.  No Vue / Tauri deps.
 */

import {
  classifyAll,
  buildGroups,
  buildMilestoneViews,
  countByStatus,
  DEFAULT_THRESHOLDS,
  type ClassifiedIssue,
  type DoneRules,
  type MilestoneView,
  type RadarCounts,
  type RadarGroup,
  type RadarIssue,
  type RadarMilestoneGroup,
  type RadarStatus,
  type RadarThresholds,
  type StageMap,
} from './deliveryRadar.ts'

/** Minimal snapshot wire shape (mirrors protocol.ts RadarSnapshotWire). */
export interface PhoneSnapshotWire {
  projectId: string
  board: unknown
  savedAt: number
}

// ── Wire-snapshot parsing ────────────────────────────────────────────────────

/** The board payload inside a saved radar snapshot. Shared with protocol.ts
 * via the `MilestoneBoard` export (G19 type unification). */
export interface MilestoneBoard {
  milestones: RadarMilestoneGroup[]
  fetchedAt?: number
  boardLinked?: boolean
  truncated?: boolean
  skippedNonGithub?: boolean
  statusOptions?: { name: string; color: string | null }[]
}

function parseBoardJson(raw: unknown): MilestoneBoard | null {
  if (!raw || typeof raw !== 'object') return null
  const o = raw as Record<string, unknown>
  if (!Array.isArray(o['milestones'])) return null
  return raw as MilestoneBoard
}

/** Flatten all issues from all snapshots into a single RadarIssue[]. */
export function extractAllIssues(
  snapshots: PhoneSnapshotWire[],
  projectNames: Record<string, string>,
): RadarIssue[] {
  const out: RadarIssue[] = []
  for (const snap of snapshots) {
    const board = parseBoardJson(snap.board)
    if (!board) continue
    const name = projectNames[snap.projectId] ?? snap.projectId
    for (const ms of board.milestones) {
      for (const row of ms.issues ?? []) {
        out.push({ ...row, projectId: snap.projectId, projectName: name })
      }
    }
  }
  return out
}

/** Pull milestone groups per project from snapshots. */
export function extractProjectMilestones(
  snapshots: PhoneSnapshotWire[],
  projectNames: Record<string, string>,
): Array<{ projectId: string; projectName: string; milestones: RadarMilestoneGroup[] }> {
  return snapshots.flatMap((snap) => {
    const board = parseBoardJson(snap.board)
    if (!board) return []
    return [
      {
        projectId: snap.projectId,
        projectName: projectNames[snap.projectId] ?? snap.projectId,
        milestones: board.milestones,
      },
    ]
  })
}

// ── Settings parsing ─────────────────────────────────────────────────────────

/** Parse the wire `doneRules` payload into a DoneRules object. */
export function parseDoneRules(raw: unknown): DoneRules {
  if (!raw || typeof raw !== 'object') return {}
  const o = raw as Record<string, unknown>
  const rules: DoneRules = {}
  if (o['stages'] && typeof o['stages'] === 'object' && !Array.isArray(o['stages'])) {
    rules.stages = o['stages'] as StageMap
  }
  if (Array.isArray(o['testers'])) {
    rules.testers = o['testers'].filter((x): x is string => typeof x === 'string')
  }
  if (Array.isArray(o['hidden'])) {
    rules.hidden = o['hidden'].filter((x): x is string => typeof x === 'string')
  }
  if (typeof o['hideUnassigned'] === 'boolean') {
    rules.hideUnassigned = o['hideUnassigned']
  }
  return rules
}

/** Parse the wire `thresholds` payload, falling back to DEFAULT_THRESHOLDS for missing keys. */
export function parsePhoneThresholds(raw: unknown): RadarThresholds {
  const def = DEFAULT_THRESHOLDS
  if (!raw || typeof raw !== 'object') return { ...def }
  const o = raw as Record<string, unknown>
  return {
    dueSoonDays: typeof o['dueSoonDays'] === 'number' ? o['dueSoonDays'] : def.dueSoonDays,
    staleDays: typeof o['staleDays'] === 'number' ? o['staleDays'] : def.staleDays,
    milestoneLagPct: typeof o['milestoneLagPct'] === 'number' ? o['milestoneLagPct'] : def.milestoneLagPct,
  }
}

// ── High-level classification helpers ────────────────────────────────────────

/** Classify all issues from the snapshots with the desktop settings. */
export function classifySnapshots(
  snapshots: PhoneSnapshotWire[],
  projectNames: Record<string, string>,
  now: number,
  thresholds: RadarThresholds,
  rules: DoneRules,
): ClassifiedIssue[] {
  const issues = extractAllIssues(snapshots, projectNames)
  return classifyAll(issues, now, thresholds, rules)
}

/** Build person or project groups from classified issues. */
export { buildGroups }

/** Build milestone views per project from snapshots. */
export function buildAllMilestoneViews(
  snapshots: PhoneSnapshotWire[],
  projectNames: Record<string, string>,
  now: number,
  thresholds: RadarThresholds,
  rules: DoneRules,
): MilestoneView[] {
  const projects = extractProjectMilestones(snapshots, projectNames)
  return projects.flatMap(({ projectId, projectName, milestones }) =>
    buildMilestoneViews({ id: projectId, name: projectName }, milestones, now, thresholds, rules),
  )
}

// ── Chip counting ────────────────────────────────────────────────────────────

export type { RadarStatus, RadarCounts }

/** Count classified issues per status. */
export { countByStatus }

/** Total active-work count across all statuses. */
export function totalActiveCount(counts: RadarCounts): number {
  return Object.values(counts).reduce((s, n) => s + n, 0)
}

/** Group count per status (groups with at least one issue of that status). */
export function countGroupsByStatus(groups: RadarGroup[], status: RadarStatus): number {
  return groups.filter((g) => (g.counts[status] ?? 0) > 0).length
}
