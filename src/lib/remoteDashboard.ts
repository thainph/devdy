// Pure logic behind the Remote Controller's first tab (mockup P11): which runs
// sit under "Running" (those asking for the user first) and which under
// "Unread". Tauri- and i18n-free so node:test can run it.

import { finishedAt, isUnread, type RunLike as InboxRunLike } from './remoteInbox.ts'
import { runTitle } from './runtimeDashboard.ts'

export interface RunLike extends InboxRunLike {
  id: string
  status: string
  created_at: string
  /** Running now by the Host's run registry (an older Host omits it). */
  live?: boolean
}

/**
 * Running now — the desktop Dashboard's rule: a Host that reports `live`
 * decides from its run registry (a live sidecar, or a conductor whose workers
 * still run). An older Host only has the DB status: `running`, never
 * `fetched` (an issue / PR run whose input was fetched but that never
 * started — it has no transcript).
 */
export function isRunning(run: { status: string; live?: boolean }): boolean {
  return typeof run.live === 'boolean' ? run.live : run.status === 'running'
}

/** A listed run's name, as the desktop Dashboard names it: its title, else
 * "PR #n" / "Issue #n" for a PR / issue run, else null (the caller's
 * "untitled" fallback). */
export function listedRunTitle(run: { title?: string | null; type: string; ref_number?: number | null }): string | null {
  return runTitle({ title: run.title ?? null, run_type: run.type, ref_number: run.ref_number ?? null })
}

/** The status a listed run's own view takes: a `running` row the Host does not
 * actually run (left over in the DB) is not shown as running. */
export function listedRunStatus(run: { status: string; live?: boolean }): string {
  return run.status === 'running' && run.live === false ? 'cancelled' : run.status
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

// ── PRs ─────────────────────────────────────────────────────────────────────

export interface PrLike {
  mapped: boolean
  existing_run_id: string | null
  updated_since_review: boolean
}

/** A PR still waiting on the user: never reviewed, or new commits since (the PR tab badge). */
export function prNeedsReview(pr: PrLike): boolean {
  return pr.mapped && (!pr.existing_run_id || pr.updated_since_review)
}

// ── What an open prompt asks ────────────────────────────────────────────────

export interface PromptLike {
  run_id: string
  request_id: string
  tool_name: string
  tool_input: unknown
}

/** A prompt in a row's subtitle: a permission (tool + short command) or a question. */
export type HomeAsk = { kind: 'permission'; tool: string; detail: string } | { kind: 'question'; text: string }

/** Longest command / question a subtitle carries (it truncates anyway). */
export const ASK_DETAIL_MAX = 80

function oneLine(s: string): string {
  const flat = s.replace(/\s+/g, ' ').trim()
  return flat.length > ASK_DETAIL_MAX ? `${flat.slice(0, ASK_DETAIL_MAX - 1)}…` : flat
}

function inputOf(req: PromptLike): Record<string, unknown> {
  const v = req.tool_input
  return v && typeof v === 'object' && !Array.isArray(v) ? (v as Record<string, unknown>) : {}
}

/** What a prompt asks, for a one-line subtitle. */
export function askOf(req: PromptLike): HomeAsk {
  const input = inputOf(req)
  if (req.tool_name === 'AskUserQuestion') {
    const first = Array.isArray(input.questions) ? (input.questions[0] as { question?: unknown } | undefined) : undefined
    return { kind: 'question', text: typeof first?.question === 'string' ? oneLine(first.question) : '' }
  }
  let detail = ''
  for (const k of ['command', 'url', 'pattern', 'query', 'file_path', 'path']) {
    if (typeof input[k] === 'string' && input[k]) {
      detail = oneLine(input[k] as string)
      break
    }
  }
  return { kind: 'permission', tool: req.tool_name, detail }
}

// ── The two sections ────────────────────────────────────────────────────────

/** One "Running" row. `run` is the listed run (for a conductor worker, which
 * is not listed, its conductor's); `runId` is the run a tap opens. */
export interface RunningRow<T> {
  runId: string
  run: T | null
  /** Set when the run under `runId` is a conductor worker. */
  workerOf: string | null
  ask: HomeAsk | null
}

export interface HomeSections<T> {
  running: RunningRow<T>[]
  unread: T[]
}

/**
 * The first tab's rows:
 *  - Running: every run with an open prompt first (`pending` is one head per
 *    run in display order — the longest blocked first), workers included,
 *    then the runs still working, the longest running first;
 *  - Unread: finished after the user last saw it, newest finish first. A run
 *    that is running or asking shows under Running only.
 */
export function homeSections<T extends RunLike>(
  runs: readonly T[],
  pending: readonly PromptLike[],
  workerParents: Readonly<Record<string, string>>,
  hasSeenState: boolean,
): HomeSections<T> {
  const byId = new Map(runs.map((r) => [r.id, r]))
  const asked = new Set<string>()
  const running: RunningRow<T>[] = []
  for (const req of pending) {
    if (asked.has(req.run_id)) continue
    asked.add(req.run_id)
    const own = byId.get(req.run_id)
    const parent = own ? undefined : workerParents[req.run_id]
    running.push({
      runId: req.run_id,
      run: own ?? (parent ? byId.get(parent) ?? null : null),
      workerOf: parent ?? null,
      ask: askOf(req),
    })
  }
  const working = runs.filter((r) => isRunning(r) && !asked.has(r.id))
  working.sort((a, b) => byOldest(ms(a.created_at), ms(b.created_at)))
  for (const run of working) running.push({ runId: run.id, run, workerOf: null, ask: null })

  const unread = runs.filter((r) => !isRunning(r) && !asked.has(r.id) && isUnread(r, hasSeenState))
  unread.sort((a, b) => (finishedAt(b) ?? 0) - (finishedAt(a) ?? 0))
  return { running, unread }
}
