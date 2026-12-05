// The web Dashboard's running sessions, as the desktop's `useRuntimeDashboard`
// builds them: the live runs of the Host's run list plus the conductor workers
// it reports (`run_list.workers`, host feature `run_list_workers`), each worker
// carrying its conductor so the shared `buildTree` nests it under its parent.
// An older Host sends no workers: the list stays flat (a conductor still shows
// as one through its `worker_count`).
// Each row's CPU / RAM and context gauge come from `process_list.run_metrics`
// (host feature `run_metrics`); an older Host leaves them unknown.
//
// Pure logic (no Vue / `@/` imports) for node:test.
import { isRunning, listedRunTitle } from '../remoteDashboard.ts'
import { classifyState, contextPercent, parseTime, type NowLine, type RtSession } from '../runtimeDashboard.ts'

/** The `RunInfo` fields this needs (the Host's run-list row). */
export interface DashboardRunLike {
  id: string
  project_id: string
  project_name: string
  title?: string | null
  type: string
  ref_number?: number | null
  status: string
  engine: string
  created_at: string
  pinned?: boolean
  protected?: boolean
  live?: boolean
  worker_count?: number
  workers_running?: number
  role?: string | null
  conductor_run_id?: string | null
}

export interface DashboardSessionsInput {
  runs: readonly DashboardRunLike[]
  workers: readonly DashboardRunLike[]
  /** The open prompt of a run, by run id (workers' prompts included). */
  pendingByRun: Readonly<Record<string, { tool_name: string } | undefined>>
  /** Active liveness notices of a run, by run id (host feature `attention`). */
  attentionByRun: Readonly<Record<string, readonly { kind: string }[] | undefined>>
  /** What each live run is doing now, by run id (`process_list.run_now`;
   * empty from an older Host: the state then rests on prompts and notices). */
  runNow?: Readonly<Record<string, RunNowLike | undefined>>
  /** Each live run's gauges, by run id (`process_list.run_metrics`; empty
   * from an older Host: CPU / RAM / context stay unknown). */
  runMetrics?: Readonly<Record<string, RunMetricsLike | undefined>>
  now: number
  untitled: string
}

export interface RunNowToolLike {
  name: string
  summary: string
  started_at: string
}

export interface RunNowLike {
  current_tool?: RunNowToolLike | null
  last_tool?: RunNowToolLike | null
  last_event_at?: string | null
}

export interface RunMetricsLike {
  cpu: number
  rss_bytes: number
  context_used: number | null
  context_limit: number | null
}

export function webDashboardSessions(i: DashboardSessionsInput): RtSession[] {
  // A worker listed in both (it should not be) is kept once, as a worker.
  const workers = i.workers.filter((w) => w.conductor_run_id && isRunning(w))
  const liveWorkers = new Map<string, number>()
  for (const w of workers) liveWorkers.set(w.conductor_run_id!, (liveWorkers.get(w.conductor_run_id!) ?? 0) + 1)
  const workerIds = new Set(workers.map((w) => w.id))
  const top = i.runs.filter((r) => isRunning(r) && !workerIds.has(r.id))
  return [
    ...top.map((r) => build(r, i, liveWorkers.get(r.id) ?? r.workers_running ?? 0)),
    // A worker whose conductor is not listed still shows (top level, as the
    // desktop's `buildTree` puts an orphan).
    ...workers.map((w) => build(w, i, 0, true)),
  ]
}

function build(run: DashboardRunLike, i: DashboardSessionsInput, liveWorkers: number, worker = false): RtSession {
  const pending = i.pendingByRun[run.id] ?? null
  const act = i.runNow?.[run.id] ?? null
  const metrics = i.runMetrics?.[run.id] ?? null
  const current = act?.current_tool ?? null
  const conductor = !worker && (run.role === 'conductor' || (run.worker_count ?? 0) > 0)
  const state = classifyState({
    pending: pending ? 1 : 0,
    conductor,
    // Listed as running while its own status is not: a conductor between
    // turns, live only through its workers.
    ended: run.status !== 'running',
    liveWorkers,
    currentTool: current?.name ?? null,
    lastEventAt: parseTime(act?.last_event_at),
    attention: (i.attentionByRun[run.id] ?? []).map((n) => n.kind),
    now: i.now,
  })
  // The desktop's now line: the prompt, else the tool running, else the
  // latest one; a conductor waiting on its workers reads as waiting.
  const now: NowLine = pending
    ? pending.tool_name === 'AskUserQuestion'
      ? { kind: 'question', tool: null, detail: '', since: null }
      : { kind: 'permission', tool: pending.tool_name, detail: '', since: null }
    : current
      ? { kind: 'tool', tool: current.name, detail: current.summary, since: parseTime(current.started_at) }
      : act?.last_tool
        ? { kind: 'last', tool: act.last_tool.name, detail: act.last_tool.summary, since: null }
        : { kind: 'none', tool: null, detail: '', since: null }
  if (state === 'idle') now.kind = 'wait'
  return {
    id: run.id,
    runId: run.id,
    projectId: run.project_id,
    projectName: run.project_name,
    title: listedRunTitle(run) ?? run.title ?? i.untitled,
    engine: run.engine === 'codex' ? 'codex' : 'claude',
    role: worker ? 'worker' : conductor ? 'conductor' : 'session',
    runType: run.type,
    refNumber: run.ref_number ?? null,
    accountName: null,
    repoProvider: null,
    repoPath: null,
    pinned: run.pinned ?? false,
    protected: run.protected ?? false,
    conductorId: worker ? (run.conductor_run_id ?? null) : null,
    live: true,
    state,
    waitingSince: null,
    startedAt: parseTime(run.created_at),
    now,
    ctxPercent: metrics ? contextPercent(metrics.context_used, metrics.context_limit) : null,
    spark: [],
    cpuPercent: metrics ? metrics.cpu : null,
    rssKb: metrics ? Math.round(metrics.rss_bytes / 1024) : null,
  }
}
