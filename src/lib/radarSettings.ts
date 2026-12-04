// What the Delivery Radar's settings dialogs (components/radar/RadarSettingsModal,
// DoneStatusesModal) read off the loaded boards, and the settings as the app DB
// keeps them (`settings.radar_settings`). Shared by the desktop store
// (stores/deliveryRadar) and the Remote Control web pane.
//
// Pure logic only — no Vue / Tauri imports — so it is unit-tested directly
// (src/lib/__tests__/radarSettings.test.mjs).
import type { RadarMilestoneGroup, RadarRole, RadarStage, RadarThresholds, StageMap } from './deliveryRadar.ts'

/** The part of a saved board these helpers read. */
export interface BoardLike {
  milestones: RadarMilestoneGroup[]
  /** Status options of the board, in board order (plain names in old snapshots). */
  statusOptions?: ({ name: string; color: string | null } | string)[]
}

export interface StatusOptionInfo {
  name: string
  color: string | null
  /** Open issues currently in this status. */
  count: number
  /** Projects whose board has this status. */
  projectIds: string[]
}

/** Every assignee seen on the given projects' issues (for the role picker). */
export function assigneesOf(boards: Record<string, BoardLike | undefined>, projectIds: string[]): string[] {
  const byKey = new Map<string, string>()
  for (const id of projectIds) {
    for (const g of boards[id]?.milestones ?? []) {
      for (const i of g.issues) for (const a of i.assignees) byKey.set(a.toLowerCase(), a)
    }
  }
  return [...byKey.values()].sort((a, b) => a.localeCompare(b))
}

/**
 * The Status options of the projects' boards merged by name (case-insensitive),
 * in board order, plus any status seen on their issues (renamed / removed columns).
 */
export function statusOptionsOf(boards: Record<string, BoardLike | undefined>, projectIds: string[]): StatusOptionInfo[] {
  const byKey = new Map<string, StatusOptionInfo>()
  const add = (projectId: string, name: string, color: string | null) => {
    let info = byKey.get(name.toLowerCase())
    if (!info) {
      info = { name, color, count: 0, projectIds: [] }
      byKey.set(name.toLowerCase(), info)
    }
    if (!info.color) info.color = color
    if (!info.projectIds.includes(projectId)) info.projectIds.push(projectId)
    return info
  }
  for (const id of projectIds) {
    const board = boards[id]
    for (const o of board?.statusOptions ?? []) {
      // Snapshots from before colours were returned hold plain names.
      const opt = typeof o === 'string' ? { name: o, color: null } : o
      add(id, opt.name, opt.color)
    }
    for (const g of board?.milestones ?? []) {
      for (const i of g.issues) {
        const name = i.status?.trim()
        if (name) add(id, name, i.statusColor).count++
      }
    }
  }
  return [...byKey.values()]
}

/** The radar settings as the app DB keeps them (what `set_radar_settings` /
 * the Host's `radar_settings_set` take). */
export interface SavedRadarSettings {
  thresholds: RadarThresholds
  stages: StageMap
  testers: string[]
  hidden: string[]
  hideUnassigned: boolean
}

/** People no longer followed: lowercased logins, `null` = the unassigned bucket. */
export type HiddenList = (string | null)[]

export function savedSettings(
  thresholds: RadarThresholds,
  stages: StageMap,
  testers: string[],
  hidden: HiddenList,
): SavedRadarSettings {
  return {
    thresholds: { ...thresholds },
    stages: { ...stages },
    testers: [...testers],
    hidden: hidden.filter((l): l is string => l !== null),
    hideUnassigned: hidden.includes(null),
  }
}

/** `hidden` with `login` (`null` = unassigned) hidden or followed again. */
export function withHidden(hidden: HiddenList, login: string | null, off: boolean): HiddenList {
  const id = login === null ? null : login.toLowerCase()
  const rest = hidden.filter((l) => l !== id)
  return off ? [...rest, id] : rest
}

/** Overrides keyed by status name (lowercased). */
export function normalizeStages(next: Record<string, RadarStage>): StageMap {
  const out: StageMap = {}
  for (const [name, stage] of Object.entries(next)) out[name.trim().toLowerCase()] = stage
  return out
}

/** Lowercased, deduplicated, sorted. */
export function normalizeTesters(logins: string[]): string[] {
  return [...new Set(logins.map((l) => l.toLowerCase()))].sort()
}

export function roleIn(testers: string[], login: string): RadarRole {
  return testers.includes(login.toLowerCase()) ? 'tester' : 'dev'
}

/** The settings dialog's member list: assignees in scope with their open
 * issues (hidden or not), anyone already hidden, and the unassigned count. */
export function radarMembers(
  open: { assignees: string[]; activeAssignees: string[] }[],
  assignees: string[],
  hidden: HiddenList,
): { people: { login: string; count: number }[]; unassigned: number } {
  const counts = new Map<string, number>()
  let unassigned = 0
  for (const i of open) {
    if (!i.assignees.length) unassigned++
    for (const a of i.activeAssignees) counts.set(a.toLowerCase(), (counts.get(a.toLowerCase()) ?? 0) + 1)
  }
  const logins = new Map<string, string>()
  for (const a of assignees) logins.set(a.toLowerCase(), a)
  for (const h of hidden) if (h !== null && !logins.has(h)) logins.set(h, h)
  return {
    people: [...logins.entries()].map(([id, login]) => ({ login, count: counts.get(id) ?? 0 })),
    unassigned,
  }
}
