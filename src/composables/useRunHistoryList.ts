// The session screen's History rail: what each row shows (label, kind, status
// dot, account · model, times), the free-text search and status filter over
// the list, and the issue / PR links of a run.
import { computed, onBeforeUnmount, ref, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { openUrl } from '@tauri-apps/plugin-opener'
import type { Repo } from '@/stores/projects'
import { useRunsStore, runActivityAt, type RunRecord } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useUILayoutStore } from '@/stores/uiLayout'
import { repoSlug } from '@/lib/issueRefUrl'
import type { RunHistoryRowView } from '@/components/run/types'
import { formatRunTimestamp, relativeAge, shortModelId } from '@/lib/runDisplay'
import { runRefLine } from '@/lib/runRef'
import { historyAgo, historyType } from '@/lib/runHistory'
import {
  defaultRunHistoryView,
  matchesRunHistoryStatus,
  matchesRunSearch,
  runHistoryFilterSummary,
  runHistoryStatusCounts,
  runHistoryViewChanged,
  type RunHistoryFlags,
  type RunHistoryStatus,
} from '@/lib/runHistoryView'
import { historyStatusLabelKey, visibleHistoryStatuses } from '@/lib/runViewHelpers'
import { visibleInterval } from '@/lib/visibleInterval'

export function useRunHistoryList(deps: {
  repos: Readonly<Ref<Repo[]>>
  currentRunId: Readonly<Ref<string | null>>
  conductorIdsWithRunningWorker: Readonly<Ref<Set<string>>>
}) {
  const { repos, currentRunId, conductorIdsWithRunningWorker } = deps
  const { t } = useI18n()
  const runsStore = useRunsStore()
  const live = useLiveRunsStore()
  const claudeStore = useClaudeAccountsStore()
  const uiLayout = useUILayoutStore()

  // Row density (persisted in the uiLayout store; shared with the worker panel),
  // set from the History search box's filter menu.
  const historyDensity = computed(() => uiLayout.listDensity)

  // Sidebar/label text for a run: its title when set (sessions, or a PR inbox
  // review titled with its author); otherwise the issue/PR's own title, else "#N".
  function runLabel(run: RunRecord): string {
    if (run.title?.trim()) return run.title.trim()
    if (run.run_type === 'session') return t('run.labelSession')
    if (run.ref_title?.trim()) return run.ref_title.trim()
    return `${run.run_type === 'analyze_issue' ? t('run.labelIssue') : t('run.labelPr')} #${run.ref_number}`
  }

  // "owner/repo" of an issue/PR run's repository, or null when unknown.
  function runRepoSlug(run: RunRecord): string | null {
    const repo = run.repo_id ? repos.value.find(r => r.id === run.repo_id) : undefined
    return repo ? repoSlug(repo) : null
  }

  // Identity line "owner/repo #N · @author" for issue/PR runs (null for sessions),
  // so reviews across many repos are told apart at a glance.
  function runRefText(run: RunRecord): string | null {
    return runRefLine(run, runRepoSlug(run), runLabel(run))
  }


  // A run is "running" for display when it is streaming itself, or when any of
  // its workers is still streaming.
  function runIsRunning(run: RunRecord): boolean {
    if (run.status === 'running') return true
    return conductorIdsWithRunningWorker.value.has(run.id)
  }

  // History rows read like the Dashboard's: a tile for the KIND of session on the
  // left (session / PR / issue / conductor), the STATUS as a dot on the right.
  function runKind(run: RunRecord) {
    return historyType({ runType: run.run_type, workerCount: runWorkerCount(run) })
  }

  /** The status dot: running (pulsing) · done · failed · cancelled · interrupted · draft (never ran / only fetched). */
  function runDot(run: RunRecord): 'running' | 'done' | 'failed' | 'cancelled' | 'interrupted' | 'draft' {
    if (runIsRunning(run)) return 'running'
    if (run.status === 'done' || run.status === 'failed' || run.status === 'cancelled' || run.status === 'interrupted') return run.status
    return 'draft'
  }

  /** Account of the row's second line: the Claude account, else the engine for Codex. */
  function runAccountText(run: RunRecord): string {
    return runClaudeAccountLabel(run) || (run.engine === 'codex' ? t('dashboard.engine.codex') : '')
  }

  /** Clock for the relative times, ticking every 30 s while the window is visible. */
  const nowTick = ref(Date.now())
  const stopNowTimer = visibleInterval(() => (nowTick.value = Date.now()), 30_000)
  onBeforeUnmount(stopNowTimer)

  /** "5 minutes ago" / "yesterday" / a date — the Dashboard History's wording. */
  function runAgo(run: RunRecord): string {
    const a = historyAgo(runActivityAt(run), nowTick.value)
    if (!a) return ''
    return a.key === 'date' ? a.date : t(`dashboard.history.ago.${a.key}`, { n: a.n }, a.n)
  }

  /**
   * Finished since the user last saw it (`seen_at`) — never the run on screen,
   * which `markSeenSoon` is about to mark seen.
   */
  function runIsUnread(run: RunRecord): boolean {
    return !!run.unread && !runIsRunning(run) && run.id !== currentRunId.value
  }

  // Tooltip for the History-row status dot.
  function runStatusTitle(run: RunRecord): string {
    if (runIsRunning(run)) return t('common.status.running')
    if (run.status === 'fetched' && run.run_type === 'session') return t('common.status.draft')
    return t(`common.status.${run.status}`)
  }

  // Worker count per conductor, from the flat run list (workers carry
  // conductor_run_id). Drives the "⎇N" badge on History rows; 0 hides it.
  const workerCountByConductor = computed(() => {
    const counts = new Map<string, number>()
    for (const r of runsStore.runs) {
      if (!r.conductor_run_id) continue
      counts.set(r.conductor_run_id, (counts.get(r.conductor_run_id) ?? 0) + 1)
    }
    return counts
  })
  function runWorkerCount(run: RunRecord): number {
    return workerCountByConductor.value.get(run.id) ?? 0
  }


  // Compact model id for dense rows: drop a leading "claude-" (the account badge
  // already implies Claude); the full id stays in the tooltip.
  function runModelShort(run: RunRecord): string {
    return shortModelId(runModelLabel(run))
  }

  // "account · model" line for compact/dense rows ('' for an unstarted session).
  function runAccountModelLine(run: RunRecord, short = true): string {
    if (!runStarted(run)) return ''
    const model = short ? runModelShort(run) : runModelLabel(run)
    const acc = runClaudeAccountLabel(run)
    return acc ? `${acc} · ${model}` : model
  }

  // Relative age for compact/dense rows: "now", "5m", "2h", "3d", "2w", then
  // months/years. The full timestamp lives in the tooltip.
  function runRelativeTime(iso: string): string {
    return relativeAge(iso, t('run.relNow'))
  }

  // Dense rows fold everything not on the single line into the row tooltip.
  function runDenseTooltip(run: RunRecord): string {
    const parts = [runLabel(run)]
    const ref = runRefText(run)
    if (ref) parts.push(ref)
    const meta = runAccountModelLine(run, false)
    if (meta) parts.push(meta)
    parts.push(runTimestamp(runActivityAt(run)))
    return parts.join('\n')
  }

  // History row: which Claude account this run used. Only Claude runs record an
  // account id (Codex has no per-run account), so we return a label just for
  // engine 'claude' with a matching, known account — otherwise '' (no badge).
  // Legacy runs with no run-level account fall back to the global ~/.claude, so
  // they intentionally show nothing rather than a guessed account.
  function runClaudeAccountLabel(run: RunRecord): string {
    if (run.engine !== 'claude' || !run.claude_account_id) return ''
    const acc = claudeStore.accounts.find((a) => a.id === run.claude_account_id)
    return acc ? acc.label : ''
  }

  // History row: the model this run runs on. Prefer the persisted per-run model
  // (resolved at start/resume); fall back to the engine name for runs that never
  // started or predate model persistence, so the badge is never empty.
  function runModelLabel(run: RunRecord): string {
    return run.model || run.engine
  }

  // A freshly created session that was never run (status 'fetched', `started_at`
  // still null) has no real model/account/activity yet — only `created_at`.
  // Showing the engine name as a model and a "last activity" that is really the
  // creation time reads as wrong. So for an unstarted session the meta block is
  // made `invisible` (kept in the layout, so the row stays the same height as a
  // full one) rather than removed. `started_at` is set the moment a run begins,
  // so it is the clean signal that there is real info worth showing.
  function runStarted(run: RunRecord): boolean {
    return !!run.started_at
  }

  // History row timestamp: date + time, so runs from the same day stay
  // distinguishable. Falls back to the raw string if the date can't be parsed.
  // Fed with `runActivityAt(run)` — the same value the list sorts by, so the
  // printed time always explains the row's position.
  function runTimestamp(iso: string): string {
    return formatRunTimestamp(iso)
  }

  // ── History search ────────────────────────────────────────────────────────
  // Free-text filter over the History list. Matching is done on what the row
  // actually shows (title/label, engine, status, issue/PR number) so whatever the
  // user reads in the list is also what they can type to find it again.
  const sessionSearch = ref('')

  // ── History filter menu ──────────────────────────────────────────────────
  // The status filter (and the density above) behind the search box's sliders
  // button, plus the "N waiting" quick filter in the header (lib/runHistoryView).
  const historyStatus = ref<RunHistoryStatus>('')
  function runHistoryFlags(run: RunRecord): RunHistoryFlags {
    return { waiting: !!pendingRequest(run.id), unread: runIsUnread(run), running: runIsRunning(run) }
  }
  /** Per-status counts over the listed (non-worker) sessions. */
  const historyCounts = computed(() =>
    runHistoryStatusCounts(runsStore.runs.filter((r) => !r.conductor_run_id).map(runHistoryFlags)),
  )
  /** Statuses of the menu: All and the ones with sessions, plus the picked one. */
  const historyStatuses = computed(() => visibleHistoryStatuses(historyCounts.value, historyStatus.value))
  function historyStatusLabel(s: RunHistoryStatus): string {
    return t(historyStatusLabelKey(s))
  }
  const historyView = computed(() => ({ status: historyStatus.value, density: historyDensity.value }))
  const historyViewChanged = computed(() => runHistoryViewChanged(historyView.value))
  const historyFilterParts = computed(() => runHistoryFilterSummary(historyView.value, historyStatusLabel))
  function resetHistoryView() {
    const d = defaultRunHistoryView()
    historyStatus.value = d.status
    uiLayout.setListDensity(d.density)
  }

  const filteredRuns = computed(() => {
    const q = sessionSearch.value
    const status = historyStatus.value
    return runsStore.runs.filter((run) =>
      matchesRunHistoryStatus(status, runHistoryFlags(run)) &&
      matchesRunSearch(q, [
        runLabel(run),
        run.title,
        runRefText(run),
        run.ref_author,
        run.engine,
        run.status,
        run.run_type,
        run.ref_number != null ? `#${run.ref_number}` : '',
      ]),
    )
  })

  // ── History list ───────────────────────────────────────────────────────────
  // Worker sessions (run.conductor_run_id set) NEVER appear in the History list —
  // they live solely in the conductor's right-side worker panel. The History list
  // therefore shows only conductors and ordinary sessions/issues/PRs, each row
  // acting on its own run.id.
  interface DisplayRun {
    run: RunRecord
  }

  // Flat view of `filteredRuns` with every worker filtered out (both workers
  // nested under a listed conductor and orphan workers whose conductor isn't
  // listed). Top-level order follows the store's sort.
  const displayRuns = computed<DisplayRun[]>(() => {
    const out: DisplayRun[] = []
    for (const run of filteredRuns.value) {
      if (run.conductor_run_id) continue
      out.push({ run })
    }
    return out
  })

  // Ids of conductors the user has protected. Protection cascades to their
  // workers for "Clear all" (the bulk cleanup keeps them), so we badge those
  // workers too even though their own `protected` flag stays false — they remain
  // individually deletable.
  const protectedConductorIds = computed(
    () =>
      new Set(
        runsStore.runs
          .filter((r) => r.role === 'conductor' && r.protected)
          .map((r) => r.id),
      ),
  )
  function isProtectedByConductor(run: RunRecord): boolean {
    return (
      !run.protected &&
      run.conductor_run_id != null &&
      protectedConductorIds.value.has(run.conductor_run_id)
    )
  }

  // A run awaiting a permission / question response (front of its live queue), or
  // undefined. Drives the animated attention icon in the History list so the user
  // knows which run needs them without a floating toast.
  function pendingRequest(runId: string) {
    return live.get(runId)?.permissionQueue[0]
  }

  // What a History row shows (components/run/RunHistoryRow), from the helpers above.
  function historyRow(run: RunRecord): RunHistoryRowView {
    const pending = pendingRequest(run.id)
    return {
      id: run.id,
      label: runLabel(run),
      kind: runKind(run),
      unread: runIsUnread(run),
      pinned: !!run.pinned,
      protected: !!run.protected,
      protectedByConductor: isProtectedByConductor(run),
      worktreeBranch: run.worktree_branch ?? null,
      refText: runRefText(run),
      workerCount: runWorkerCount(run),
      started: runStarted(run),
      accountText: runAccountText(run),
      modelShort: runModelShort(run),
      accountModelLine: runAccountModelLine(run, false),
      timestamp: runTimestamp(runActivityAt(run)),
      relativeTime: runRelativeTime(runActivityAt(run)),
      ago: runAgo(run),
      statusTitle: runStatusTitle(run),
      dot: runDot(run),
      pending: pending ? (pending.tool_name === 'AskUserQuestion' ? 'question' : 'permission') : null,
      denseTooltip: runDenseTooltip(run),
    }
  }
  // One stable array per change of what the rows read (runs, pending prompts, the
  // 30 s clock…), so re-renders of the conversation don't re-render the rows.
  const historyRows = computed(() => displayRuns.value.map(({ run }) => historyRow(run)))

  // Build the GitHub URL for an issue/PR run, or null if we can't resolve the repo.
  function runGithubUrl(run: RunRecord): string | null {
    if (run.run_type === 'session' || run.ref_number == null) return null
    const repo = repos.value.find(r => r.id === run.repo_id)
    if (!repo?.github_owner || !repo?.github_repo) return null
    const kind = run.run_type === 'analyze_issue' ? 'issues' : 'pull'
    return `https://github.com/${repo.github_owner}/${repo.github_repo}/${kind}/${run.ref_number}`
  }

  async function openRunInBrowser(run: RunRecord) {
    const url = runGithubUrl(run)
    if (url) await openUrl(url)
  }

  return {
    historyDensity,
    runLabel,
    runRefText,
    runIsUnread,
    sessionSearch,
    historyStatus,
    historyCounts,
    historyStatuses,
    historyStatusLabel,
    historyViewChanged,
    historyFilterParts,
    resetHistoryView,
    displayRuns,
    pendingRequest,
    historyRows,
    runGithubUrl,
    openRunInBrowser,
  }
}
