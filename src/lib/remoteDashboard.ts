// Pure logic behind the Remote Controller's first tab (the Work Dashboard on a
// phone): which rows each card shows (at most `CARD_ROWS`, most urgent first)
// and the counts of the "Needs you now" tiles. Tauri- and i18n-free so
// node:test can run it.
//
// It only reads what the phone already has: the run list, the Slack thread
// list, the todo list, the PR inbox and the Delivery Radar snapshots. The
// desktop spec's signals the phone has no data for are approximated (see each
// function).

import {
  buildMilestoneViews,
  DEFAULT_THRESHOLDS,
  type RadarIssueRow,
  type RadarMilestoneGroup,
} from './deliveryRadar.ts'
import { daysUntil as todoDaysUntil } from './todoDue.ts'

/** Rows a dashboard card shows before "See all". */
export const CARD_ROWS = 3

/** A card's rows and how many there are in all. */
export interface CardPick<T> {
  top: T[]
  total: number
}

function pick<T>(items: T[]): CardPick<T> {
  return { top: items.slice(0, CARD_ROWS), total: items.length }
}

function ms(ts: string | null | undefined): number {
  if (!ts) return Number.NaN
  // The Host's run times may be SQLite `YYYY-MM-DD HH:MM:SS` (UTC, no zone).
  const iso = /^\d{4}-\d{2}-\d{2} \d/.test(ts) ? `${ts.replace(' ', 'T')}Z` : ts
  return new Date(iso).getTime()
}

/** Oldest first; unparsable times last. */
function byOldest(a: number, b: number): number {
  const na = Number.isNaN(a)
  const nb = Number.isNaN(b)
  if (na || nb) return na === nb ? 0 : na ? 1 : -1
  return a - b
}

// ── Running sessions ────────────────────────────────────────────────────────

export interface RunLike {
  id: string
  status: string
  created_at: string
}

/** Runs still working (`fetched` = an issue run being prepared). */
export function isRunning(run: RunLike): boolean {
  return run.status === 'running' || run.status === 'fetched'
}

/** Running sessions: those waiting on a prompt first, then the longest running. */
export function runningSessions<T extends RunLike>(runs: T[], pendingRunIds: ReadonlySet<string>): CardPick<T> {
  const list = runs.filter(isRunning)
  list.sort((a, b) => {
    const pa = pendingRunIds.has(a.id)
    const pb = pendingRunIds.has(b.id)
    if (pa !== pb) return pa ? -1 : 1
    return byOldest(ms(a.created_at), ms(b.created_at))
  })
  return pick(list)
}

// ── Slack ───────────────────────────────────────────────────────────────────

export interface SlackThreadLike {
  id: string
  new_count: number
  updated_at: string
  fetched_at: string | null
}

/**
 * Threads waiting for the user. The desktop's "customer wrote last" needs the
 * customer tags the phone does not get, so "has messages not read yet" stands
 * in for it — the longest waiting first.
 */
export function slackWaiting<T extends SlackThreadLike>(threads: T[]): CardPick<T> {
  const list = threads.filter((th) => th.new_count > 0)
  list.sort((a, b) => byOldest(ms(a.updated_at), ms(b.updated_at)) || b.new_count - a.new_count)
  return pick(list)
}

/** When the Slack list was last fetched from Slack: its most recent thread fetch. */
export function slackFetchedAt(threads: SlackThreadLike[]): number | null {
  let latest: number | null = null
  for (const th of threads) {
    const at = ms(th.fetched_at)
    if (!Number.isNaN(at) && (latest === null || at > latest)) latest = at
  }
  return latest
}

// ── Todos ───────────────────────────────────────────────────────────────────

export interface TodoLike {
  id: string
  done: boolean
  due_date?: string | null
  due_time?: string | null
  created_at: string
}

export interface TodoNeed<T> extends CardPick<T> {
  overdue: number
  today: number
}

/**
 * Open todos due today or earlier: the most overdue first, then today's by
 * time (untimed last), then the oldest.
 */
export function todosNeedingAction<T extends TodoLike>(todos: T[], today: string): TodoNeed<T> {
  const due = todos
    .map((todo) => ({ todo, left: todo.done ? null : todoDaysUntil(todo.due_date, today) }))
    .filter((x): x is { todo: T; left: number } => x.left !== null && x.left <= 0)
  due.sort((a, b) => {
    if (a.left !== b.left) return a.left - b.left
    const ta = a.todo.due_time || '99:99'
    const tb = b.todo.due_time || '99:99'
    if (ta !== tb) return ta < tb ? -1 : 1
    return a.todo.created_at < b.todo.created_at ? -1 : a.todo.created_at > b.todo.created_at ? 1 : 0
  })
  const overdue = due.filter((x) => x.left < 0).length
  return { ...pick(due.map((x) => x.todo)), overdue, today: due.length - overdue }
}

// ── PRs ─────────────────────────────────────────────────────────────────────

export interface PrLike {
  key: string
  author_is_bot: boolean
  draft: boolean
  updated_at: string
  mapped: boolean
  existing_run_id: string | null
  updated_since_review: boolean
}

/** A PR still waiting on the user: never reviewed, or new commits since (the PR tab badge). */
export function prNeedsReview(pr: PrLike): boolean {
  return pr.mapped && (!pr.existing_run_id || pr.updated_since_review)
}

/**
 * PRs waiting on the user: new commits since the review first, then people's
 * ready PRs before drafts and bots, the longest waiting first (`updated_at`
 * stands in for the review request time the phone does not get).
 */
export function prsWaiting<T extends PrLike>(items: T[]): CardPick<T> {
  const rank = (pr: PrLike) => (pr.updated_since_review ? 0 : pr.author_is_bot ? 3 : pr.draft ? 2 : 1)
  const list = items.filter(prNeedsReview)
  list.sort((a, b) => rank(a) - rank(b) || byOldest(ms(a.updated_at), ms(b.updated_at)))
  return pick(list)
}

// ── Projects at risk (Delivery Radar) ───────────────────────────────────────

export interface RadarSnapshotLike {
  projectId: string
  board: unknown
  savedAt: number
}

/** Red = something is late; amber = needs attention; ok = no signal. */
export type RiskLevel = 'risk' | 'attention' | 'ok'

/** Why a project is flagged — the most urgent signal, for the row's subtitle. */
export type RiskReason =
  | { kind: 'milestone_overdue'; title: string; days: number }
  | { kind: 'milestone_lag'; title: string; elapsedPct: number; closedPct: number }
  | { kind: 'issue_overdue'; number: number; title: string; days: number; assignee: string | null }
  | { kind: 'issue_due_soon'; number: number; title: string; days: number }
  | { kind: 'issue_not_started'; number: number; title: string }
  | { kind: 'issue_stale'; number: number; title: string }
  | { kind: 'milestone_at_risk'; title: string }

export interface ProjectRisk {
  projectId: string
  level: RiskLevel
  reason: RiskReason | null
  /** Open issues past their deadline. */
  lateIssues: number
  savedAt: number
}

export interface ProjectRisks {
  /** Flagged projects (red, then amber), at most `CARD_ROWS`. */
  top: ProjectRisk[]
  /** Flagged projects in all. */
  total: number
  /** Red projects (the tile's count). */
  risk: number
  /** Projects with no signal. */
  ok: number
}

function str(v: unknown): string | null {
  return v == null ? null : String(v)
}

/** A board issue as the radar reads it, tolerant of older / partial snapshots. */
function toIssue(raw: unknown): RadarIssueRow {
  const i = (raw ?? {}) as Record<string, unknown>
  return {
    repo: String(i.repo ?? ''),
    number: Number(i.number ?? 0),
    title: String(i.title ?? ''),
    htmlUrl: String(i.htmlUrl ?? ''),
    updatedAt: String(i.updatedAt ?? ''),
    assignees: Array.isArray(i.assignees) ? i.assignees.map(String) : [],
    startDate: str(i.startDate),
    deadline: str(i.deadline),
    status: str(i.status),
    statusColor: str(i.statusColor),
    state: str(i.state),
    parent: null,
    deadlineInherited: Boolean(i.deadlineInherited),
  }
}

function toMilestone(raw: unknown): RadarMilestoneGroup {
  const m = (raw ?? {}) as Record<string, unknown>
  return {
    title: String(m.title ?? ''),
    dueOn: str(m.dueOn),
    openCount: Number(m.openCount ?? 0),
    closedCount: Number(m.closedCount ?? 0),
    countsKnown: m.countsKnown === undefined ? undefined : Boolean(m.countsKnown),
    noMilestone: m.noMilestone === undefined ? undefined : Boolean(m.noMilestone),
    closedAt: str(m.closedAt),
    issues: Array.isArray(m.issues) ? m.issues.map(toIssue) : [],
  }
}

/** The milestones of a saved board (empty for a board the phone cannot read). */
export function snapshotMilestones(board: unknown): RadarMilestoneGroup[] {
  const ms = (board as { milestones?: unknown } | null)?.milestones
  return Array.isArray(ms) ? ms.map(toMilestone) : []
}

/**
 * One project's health from its saved Radar board (desktop spec "Dự án có rủi
 * ro trễ"): red when an issue or a milestone is overdue; amber when an issue
 * is due soon / not started / stale, or a milestone lags or is at risk. The
 * phone has no done rules (stages, testers, hidden people): the defaults apply.
 */
export function projectRisk(snap: RadarSnapshotLike, now: number): ProjectRisk {
  const views = buildMilestoneViews(
    { id: snap.projectId, name: snap.projectId },
    snapshotMilestones(snap.board),
    now,
    DEFAULT_THRESHOLDS,
  )
  const open = views.filter((v) => v.health !== 'done')
  const issues = open.flatMap((v) => v.issues)
  const lateIssues = issues.filter((i) => i.radar === 'overdue').length
  const base = { projectId: snap.projectId, lateIssues, savedAt: snap.savedAt }

  const mOverdue = open
    .filter((v) => v.health === 'overdue')
    .sort((a, b) => (a.daysLeft ?? 0) - (b.daysLeft ?? 0))[0]
  if (mOverdue) {
    return { ...base, level: 'risk', reason: { kind: 'milestone_overdue', title: mOverdue.title, days: -(mOverdue.daysLeft ?? 0) } }
  }
  const iOverdue = issues
    .filter((i) => i.radar === 'overdue')
    .sort((a, b) => (a.daysLeft ?? 0) - (b.daysLeft ?? 0))[0]
  if (iOverdue) {
    return {
      ...base,
      level: 'risk',
      reason: {
        kind: 'issue_overdue',
        number: iOverdue.number,
        title: iOverdue.title,
        days: -(iOverdue.daysLeft ?? 0),
        assignee: iOverdue.activeAssignees[0] ?? iOverdue.assignees[0] ?? null,
      },
    }
  }
  const lag = open.find((v) => v.health === 'lag')
  if (lag) {
    return {
      ...base,
      level: 'attention',
      reason: { kind: 'milestone_lag', title: lag.title, elapsedPct: Math.round(lag.elapsedPct ?? 0), closedPct: Math.round(lag.closedPct ?? 0) },
    }
  }
  const soon = issues
    .filter((i) => i.radar === 'due-soon')
    .sort((a, b) => (a.daysLeft ?? 0) - (b.daysLeft ?? 0))[0]
  if (soon) {
    return { ...base, level: 'attention', reason: { kind: 'issue_due_soon', number: soon.number, title: soon.title, days: soon.daysLeft ?? 0 } }
  }
  const notStarted = issues.find((i) => i.radar === 'not-started')
  if (notStarted) {
    return { ...base, level: 'attention', reason: { kind: 'issue_not_started', number: notStarted.number, title: notStarted.title } }
  }
  const stale = issues.find((i) => i.radar === 'stale')
  if (stale) {
    return { ...base, level: 'attention', reason: { kind: 'issue_stale', number: stale.number, title: stale.title } }
  }
  const atRisk = open.find((v) => v.health === 'at-risk')
  if (atRisk) {
    return { ...base, level: 'attention', reason: { kind: 'milestone_at_risk', title: atRisk.title } }
  }
  return { ...base, level: 'ok', reason: null }
}

/** Every snapshot's health: red first (most late issues first), then amber. */
export function projectRisks(snapshots: RadarSnapshotLike[], now: number): ProjectRisks {
  const all = snapshots.map((s) => projectRisk(s, now))
  const flagged = all.filter((r) => r.level !== 'ok')
  flagged.sort((a, b) => {
    if (a.level !== b.level) return a.level === 'risk' ? -1 : 1
    return b.lateIssues - a.lateIssues || a.projectId.localeCompare(b.projectId)
  })
  return {
    top: flagged.slice(0, CARD_ROWS),
    total: flagged.length,
    risk: flagged.filter((r) => r.level === 'risk').length,
    ok: all.length - flagged.length,
  }
}
