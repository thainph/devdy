// Power-loss recovery: runs the previous app session left mid-turn are marked
// `interrupted` at startup. The backend lists them (`list_interrupted_runs`),
// resumes a selection (`resume_interrupted_runs`) or dismisses it
// (`dismiss_interrupted_runs`); this is the pure side of the recovery dialog —
// grouping by project, nesting a conductor's workers, and the checkbox logic
// (a conductor's box drives its workers'). No Tauri imports: node:test covers it.

/** Uncommitted changes in a run's working directory (`git status`). */
export interface GitDirty {
  changed: number
  untracked: number
}

/** One row of `list_interrupted_runs` (mirrors `runs::recovery::InterruptedRun`). */
export interface InterruptedRun {
  run_id: string
  project_id: string
  project_name: string
  title: string | null
  run_type: string
  ref_number: number | null
  engine: string
  model: string | null
  worktree_path: string | null
  cwd: string
  interrupted_at: string | null
  started_at: string | null
  resumable: boolean
  role: string | null
  conductor_run_id: string | null
  worker_ids: string[]
  git: GitDirty | null
}

export type ResumeOutcome = 'resumed' | 'not_resumable' | 'not_interrupted' | 'cap_reached' | 'failed'

export interface ResumeResult {
  run_id: string
  outcome: ResumeOutcome
  conductor_run_id: string | null
  error: string | null
}

export interface ResumeReport {
  results: ResumeResult[]
}

/** A top-level row of the dialog: a run, with its interrupted workers nested. */
export interface InterruptedItem {
  run: InterruptedRun
  workers: InterruptedRun[]
}

export interface InterruptedProjectGroup {
  projectId: string
  projectName: string
  items: InterruptedItem[]
}

/**
 * Group by project (first-seen order, i.e. the backend's newest-first), with
 * each worker nested under its conductor when that conductor is interrupted
 * too; a worker whose conductor isn't listed stands on its own.
 */
export function groupInterrupted(rows: InterruptedRun[]): InterruptedProjectGroup[] {
  const ids = new Set(rows.map((r) => r.run_id))
  const byId = new Map(rows.map((r) => [r.run_id, r]))
  const groups = new Map<string, InterruptedProjectGroup>()
  for (const r of rows) {
    if (r.conductor_run_id && ids.has(r.conductor_run_id)) continue
    let g = groups.get(r.project_id)
    if (!g) {
      g = { projectId: r.project_id, projectName: r.project_name, items: [] }
      groups.set(r.project_id, g)
    }
    const workers = r.worker_ids.map((w) => byId.get(w)).filter((w): w is InterruptedRun => !!w)
    g.items.push({ run: r, workers })
  }
  return [...groups.values()]
}

/** The initial selection: every resumable run. */
export function defaultSelection(rows: InterruptedRun[]): Set<string> {
  return new Set(rows.filter((r) => r.resumable).map((r) => r.run_id))
}

/**
 * Tick / untick a run. A conductor carries its workers (the backend resumes /
 * dismisses them with it): ticking it ticks all of them, unticking clears
 * them, and while it is ticked its workers can't be unticked on their own
 * (see `workerLocked`). With the conductor unticked a worker goes on its own.
 */
export function toggleRun(rows: InterruptedRun[], selected: ReadonlySet<string>, runId: string, on: boolean): Set<string> {
  const next = new Set(selected)
  const run = rows.find((r) => r.run_id === runId)
  if (!run || workerLocked(run, selected)) return next
  const ids = new Set(rows.map((r) => r.run_id))
  for (const id of [runId, ...run.worker_ids.filter((w) => ids.has(w))]) {
    if (on) next.add(id)
    else next.delete(id)
  }
  return next
}

/** A worker whose conductor is ticked: it goes with the conductor. */
export function workerLocked(run: InterruptedRun, selected: ReadonlySet<string>): boolean {
  return !!run.conductor_run_id && selected.has(run.conductor_run_id)
}

/** A row's checkbox: a conductor unticked with some of its workers ticked is mixed. */
export function checkState(item: InterruptedItem, selected: ReadonlySet<string>): boolean | 'mixed' {
  if (selected.has(item.run.run_id)) return true
  return item.workers.some((w) => selected.has(w.run_id)) ? 'mixed' : false
}

/**
 * The ids to send for a resume / dismiss of `selected`: a ticked conductor
 * alone (it brings its workers), else the ticked workers one by one.
 */
export function selectionToSend(rows: InterruptedRun[], selected: ReadonlySet<string>): string[] {
  const out: string[] = []
  for (const g of groupInterrupted(rows)) {
    for (const item of g.items) {
      if (selected.has(item.run.run_id)) out.push(item.run.run_id)
      else for (const w of item.workers) if (selected.has(w.run_id)) out.push(w.run_id)
    }
  }
  return out
}

/** Counts per outcome for the toast after a resume. */
export function summarizeReport(report: ResumeReport): Record<ResumeOutcome, number> {
  const out: Record<ResumeOutcome, number> = { resumed: 0, not_resumable: 0, not_interrupted: 0, cap_reached: 0, failed: 0 }
  for (const r of report.results) out[r.outcome] += 1
  return out
}

/** What the toasts after a resume say: how many resumed, how many did not, and
 * the first failure's error (raw text on the desktop, a short code on the web). */
export function resumeToastMessages(report: ResumeReport): { resumed: number; notDone: number; firstError: string | null } {
  const s = summarizeReport(report)
  return {
    resumed: s.resumed,
    notDone: s.failed + s.not_resumable + s.cap_reached,
    firstError: report.results.find((r) => r.outcome === 'failed' && r.error)?.error ?? null,
  }
}

/** One interrupted run as Remote Control sends it (`interrupted_runs` frame):
 * no paths — the worktree's folder name only. */
export interface InterruptedRunWire {
  run_id: string
  project_id: string
  project_name: string
  title?: string | null
  run_type: string
  ref_number?: number | null
  engine: string
  model?: string | null
  worktree_name?: string | null
  interrupted_at?: string | null
  resumable: boolean
  role?: string | null
  conductor_run_id?: string | null
  worker_ids?: string[]
  git_changed?: number | null
  git_untracked?: number | null
}

/** The desktop row shape the shared panel takes, from the wire (the worktree
 * name stands in for its path: the panel only shows the last segment). */
export function fromWire(w: InterruptedRunWire): InterruptedRun {
  return {
    run_id: w.run_id,
    project_id: w.project_id,
    project_name: w.project_name,
    title: w.title ?? null,
    run_type: w.run_type,
    ref_number: w.ref_number ?? null,
    engine: w.engine,
    model: w.model ?? null,
    worktree_path: w.worktree_name ?? null,
    cwd: '',
    interrupted_at: w.interrupted_at ?? null,
    started_at: null,
    resumable: w.resumable,
    role: w.role ?? null,
    conductor_run_id: w.conductor_run_id ?? null,
    worker_ids: w.worker_ids ?? [],
    git: w.git_changed == null && w.git_untracked == null ? null : { changed: w.git_changed ?? 0, untracked: w.git_untracked ?? 0 },
  }
}

const str = (v: unknown): string | null => (typeof v === 'string' ? v : null)
const num = (v: unknown): number | null => (typeof v === 'number' && Number.isFinite(v) ? v : null)
const OUTCOMES: readonly ResumeOutcome[] = ['resumed', 'not_resumable', 'not_interrupted', 'cap_reached', 'failed']

/** One `interrupted_runs` row off the wire, or null when malformed. */
export function parseInterruptedRunWire(v: unknown): InterruptedRunWire | null {
  const o = v && typeof v === 'object' ? (v as Record<string, unknown>) : null
  if (!o) return null
  const [run_id, project_id, run_type, engine] = [str(o.run_id), str(o.project_id), str(o.run_type), str(o.engine)]
  if (!run_id || !project_id || !run_type || !engine) return null
  return {
    run_id,
    project_id,
    project_name: str(o.project_name) ?? '',
    title: str(o.title),
    run_type,
    ref_number: num(o.ref_number),
    engine,
    model: str(o.model),
    worktree_name: str(o.worktree_name),
    interrupted_at: str(o.interrupted_at),
    resumable: o.resumable === true,
    role: str(o.role),
    conductor_run_id: str(o.conductor_run_id),
    worker_ids: Array.isArray(o.worker_ids) ? o.worker_ids.filter((w): w is string => typeof w === 'string') : [],
    git_changed: num(o.git_changed),
    git_untracked: num(o.git_untracked),
  }
}

/** One `interrupted_resumed` outcome off the wire, or null when malformed. */
export function parseResumeResult(v: unknown): ResumeResult | null {
  const o = v && typeof v === 'object' ? (v as Record<string, unknown>) : null
  const run_id = o ? str(o.run_id) : null
  const outcome = o ? str(o.outcome) : null
  if (!o || !run_id || !outcome || !OUTCOMES.includes(outcome as ResumeOutcome)) return null
  return { run_id, outcome: outcome as ResumeOutcome, conductor_run_id: str(o.conductor_run_id), error: str(o.error) }
}
