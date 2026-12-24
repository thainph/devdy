// The Remote Control web RunPane's History rail: wire `RunInfo` rows mapped to
// the shared RunHistoryRow view model (src/lib/runViewTypes), in the desktop
// RunView's wording and order. Pure (the caller passes `t` and the clock) so
// node:test runs it: src/lib/__tests__/runRows.test.mjs.
import { isRunning, listedRunStatus } from '../remoteDashboard.ts'
import { isUnread } from '../remoteInbox.ts'
import { historyAgo, historyType } from '../runHistory.ts'
import { formatRunTimestamp, relativeAge } from '../runDisplay.ts'
import { matchesRunSearch } from '../runHistoryView.ts'
import type { RunDot, RunHistoryRowView } from '../runViewTypes'

/** The wire fields a row reads (a subset of the Controller's `RunInfo`). */
export interface WebRunInfo {
  id: string
  project_id: string
  title?: string | null
  /** The run's kind as stored (`session`, `analyze_issue`, `review_pr`, …). */
  type: string
  ref_number?: number | null
  status: string
  engine: string
  /** The model the run uses (a Host that does not report it: hidden). */
  model?: string | null
  created_at: string
  updated_at?: string | null
  finished_at?: string | null
  pinned?: boolean
  pin_order?: number
  seen_at?: string | null
  worker_count?: number
  protected?: boolean
  worktree_branch?: string | null
  live?: boolean
}

/** `t(key, params?, plural?)`, as vue-i18n's. */
export type Translate = (key: string, params?: Record<string, unknown>, plural?: number) => string

export interface WebRunRowContext {
  t: Translate
  /** The clock the relative times read (ms). */
  now: number
  /** The run on screen (never unread). */
  selectedId: string | null
  /** The Host keeps read state (`seen`): without it nothing is unread. */
  hasSeenState: boolean
  /** The head prompt a run waits on, by run id. */
  pendingTool: (runId: string) => string | null
}

/** Host times may be SQLite `YYYY-MM-DD HH:MM:SS` (UTC, no zone). */
function iso(ts: string): string {
  return /^\d{4}-\d{2}-\d{2} \d/.test(ts) ? `${ts.replace(' ', 'T')}Z` : ts
}

/** When the row last saw activity — the value the Host sorts by. */
export function webRunActivityAt(run: WebRunInfo): string {
  return iso(run.updated_at ?? run.finished_at ?? run.created_at)
}

/** The row's label: its title, "Session", or "PR / Issue #n" (desktop wording). */
export function webRunLabel(run: WebRunInfo, t: Translate): string {
  if (run.title?.trim()) return run.title.trim()
  if (run.type === 'session') return t('run.labelSession')
  return `${run.type === 'analyze_issue' ? t('run.labelIssue') : t('run.labelPr')} #${run.ref_number ?? ''}`
}

/** The status dot: running (pulsing) · done · failed · cancelled · interrupted · draft. */
export function webRunDot(run: WebRunInfo): RunDot {
  if (isRunning(run)) return 'running'
  // A `running` row the Host does not actually run (left over) reads cancelled.
  const status = listedRunStatus(run)
  if (status === 'done' || status === 'failed' || status === 'cancelled' || status === 'interrupted') return status
  return 'draft'
}

function statusTitle(run: WebRunInfo, t: Translate): string {
  if (isRunning(run)) return t('common.status.running')
  if (run.status === 'fetched' && run.type === 'session') return t('common.status.draft')
  return t(`common.status.${run.status}`)
}

function ago(at: string, ctx: WebRunRowContext): string {
  const a = historyAgo(at, ctx.now)
  if (!a) return ''
  return a.key === 'date' ? a.date : ctx.t(`dashboard.history.ago.${a.key}`, { n: a.n }, a.n)
}

/** One History row. */
export function webRunRow(run: WebRunInfo, ctx: WebRunRowContext): RunHistoryRowView {
  const { t } = ctx
  const label = webRunLabel(run, t)
  const at = webRunActivityAt(run)
  const started = run.status !== 'fetched'
  const accountText = run.engine === 'codex' ? t('dashboard.engine.codex') : ''
  const model = run.model?.trim() || ''
  const modelShort = model.replace(/^claude-/, '')
  const accountModelLine = started ? [accountText, model].filter(Boolean).join(' · ') : ''
  const timestamp = formatRunTimestamp(at)
  const tool = ctx.pendingTool(run.id)
  const refText = run.type !== 'session' && run.ref_number != null ? `#${run.ref_number}` : null
  const dense = [label]
  if (refText) dense.push(refText)
  if (accountModelLine) dense.push(accountModelLine)
  dense.push(timestamp)
  return {
    id: run.id,
    label,
    kind: historyType({ runType: run.type, workerCount: run.worker_count ?? 0 }),
    unread: run.id !== ctx.selectedId && !isRunning(run) && isUnread(run, ctx.hasSeenState),
    pinned: !!run.pinned,
    protected: !!run.protected,
    protectedByConductor: false,
    worktreeBranch: run.worktree_branch ?? null,
    refText,
    workerCount: run.worker_count ?? 0,
    started,
    accountText,
    modelShort,
    accountModelLine,
    timestamp,
    relativeTime: relativeAge(at, t('run.relNow'), ctx.now),
    ago: ago(at, ctx),
    statusTitle: statusTitle(run, t),
    dot: webRunDot(run),
    pending: tool ? (tool === 'AskUserQuestion' ? 'question' : 'permission') : null,
    denseTooltip: dense.join('\n'),
  }
}

/** A project's sessions for the rail: pinned first in their manual order,
 * then latest activity (the desktop History order), narrowed by the search box. */
export function webProjectRuns<T extends WebRunInfo>(runs: readonly T[], projectId: string, query: string, t: Translate): T[] {
  const time = (r: T) => {
    const ms = new Date(webRunActivityAt(r)).getTime()
    return Number.isNaN(ms) ? 0 : ms
  }
  return runs
    .filter((r) => r.project_id === projectId)
    .filter((r) =>
      matchesRunSearch(query, [
        webRunLabel(r, t),
        r.title,
        r.engine,
        r.status,
        r.type,
        r.ref_number != null ? `#${r.ref_number}` : '',
      ]),
    )
    .sort((a, b) => {
      if (!!a.pinned !== !!b.pinned) return a.pinned ? -1 : 1
      if (a.pinned) {
        // Pinned rows hold their place; an older Host sends no order (0) and
        // falls back to activity.
        const byOrder = (a.pin_order ?? 0) - (b.pin_order ?? 0)
        if (byOrder) return byOrder
      }
      return time(b) - time(a) || (a.id < b.id ? -1 : 1)
    })
}
