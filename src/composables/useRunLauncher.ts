// Getting a run going: the run-blocking budget preflight, Run on a fetched
// issue / PR, a fresh session, the first message launching a fetched run as a
// conductor (every session is one), and the cross-engine handoff
// (Claude ↔ Codex). Failures only the UI saw go into the run's own log.
import { computed, ref, type Ref, type ShallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { invoke } from '@/lib/tauri'
import { useRunsStore, type RunRecord } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useConductorStore } from '@/stores/conductor'
import { useAppSettingsStore } from '@/stores/appSettings'
import { useEnginesStore, type EngineId } from '@/stores/engines'
import type { RunTranscript } from '@/lib/runTranscript'
import type { ImageAttachment } from '@/lib/streamEvents'
import { resolvePermissionMode } from '@/lib/engineOptions'
import type { useFollowAfterSend } from '@/composables/useFollowAfterSend'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'

export function useRunLauncher(deps: {
  projectId: Readonly<Ref<string>>
  currentRunId: Ref<string | null>
  currentRun: Readonly<Ref<RunRecord | undefined>>
  currentStatus: Readonly<Ref<string>>
  effectiveEngine: Readonly<Ref<string>>
  permissionMode: Readonly<Ref<string>>
  /** The launch-time worker cap of a fresh conductor. */
  conductorMaxWorkers: Readonly<Ref<number>>
  transcriptRef: ShallowRef<RunTranscript | null>
  follow: ReturnType<typeof useFollowAfterSend>
  scrollOutputToBottom: () => void
  loadRunLog: (runId: string) => Promise<void>
  focusComposer: () => void
}) {
  const {
    projectId,
    currentRunId,
    currentRun,
    currentStatus,
    effectiveEngine,
    permissionMode,
    conductorMaxWorkers,
    transcriptRef,
    follow,
    scrollOutputToBottom,
    loadRunLog,
    focusComposer,
  } = deps
  const { t } = useI18n()
  const { confirm } = useConfirm()
  const { toast } = useToast()
  const runsStore = useRunsStore()
  const live = useLiveRunsStore()
  const conductorStore = useConductorStore()
  const appSettings = useAppSettingsStore()
  const enginesStore = useEnginesStore()

  function setLocalRunStatus(runId: string, status: RunRecord['status'], engine?: string) {
    const run = runsStore.runs.find(r => r.id === runId)
    if (run) {
      run.status = status
      if (engine) run.engine = engine
    }
  }

  // Preflight the run-blocking guardrail for `engine` BEFORE the UI echoes the
  // user's message or flips a run into "running". Returns the override flag to
  // pass to the backend (false = under budget, true = user chose to proceed
  // anyway), or `null` when the user declines — in which case the caller must
  // abort without touching the timeline.
  async function preflightBudget(engine: string): Promise<boolean | null> {
    let isOver = false
    try {
      const status = await invoke<{ is_over: boolean }>('get_run_budget', {
        engine,
        runId: currentRunId.value,
        projectId: projectId.value,
      })
      isOver = status.is_over
    } catch {
      return false // can't determine the verdict → don't block the user
    }
    if (!isOver) return false
    const proceed = await confirm({
      title: t('run.budgetExceededTitle'),
      message: t('run.budgetConfirmMessage'),
      confirmLabel: t('run.continue'),
      variant: 'primary',
    })
    return proceed ? true : null
  }

  // A second click while the first start is still awaiting (budget check, launch)
  // would be refused by the backend as "already active" — and reset the live view.
  let startingRun = false
  async function handleStartRun() {
    if (!currentRunId.value || startingRun) return
    startingRun = true
    try {
      await startRunOnce(currentRunId.value)
    } finally {
      startingRun = false
    }
  }

  async function startRunOnce(id: string) {
    const engine = effectiveEngine.value

    const override = await preflightBudget(engine)
    if (override === null) return // over budget and declined — start nothing

    // A never-started issue/PR run launches as a conductor on its default
    // issue/PR prompt (empty goal). A fresh session can't get here without a goal
    // — primaryDisabled blocks the empty Run.
    if (currentStatus.value === 'fetched') {
      await launchConductor(id, '', [], override)
      return
    }

    // A fresh start rewrites the run's log: the transcript begins again.
    transcriptRef.value?.restart()
    setLocalRunStatus(id, 'running', engine)
    follow.onSend() // follow the response as it streams in
    await live.activate(id, projectId.value)

    try {
      await runsStore.startRun(
        id,
        permissionMode.value || undefined,
        undefined,
        undefined,
        override,
      )
    } catch (e) {
      // Another surface (phone, conductor) launched it first: that turn is live.
      if (String(e).includes('Run is already active')) {
        setLocalRunStatus(id, 'running', engine)
        return
      }
      live.setStatus(id, 'failed')
      setLocalRunStatus(id, 'failed')
      void reportLocalLine(id, `Error: ${String(e)}`)
    }
  }

  // Create a standalone work session (not tied to a GitHub issue/PR) and focus
  // the composer so the user can type the first instruction right away.
  const creatingSession = ref(false)
  async function createSessionWithEngine() {
    if (creatingSession.value) return
    creatingSession.value = true
    try {
      const run = await runsStore.createSessionRun(projectId.value)
      await runsStore.fetchRuns(projectId.value)
      await loadRunLog(run.id)
      focusComposer()
    } catch (e) {
      toast.error(t('run.createSessionFailed', { error: String(e) }))
    } finally {
      creatingSession.value = false
    }
  }

  // The single creation path: a fresh session is a pre-launch conductor (the
  // worker sidebar opens so the cap can be set); its first message becomes the
  // goal and launches it via conductorStore.start (see launchConductor).
  async function handleNewSession() {
    await createSessionWithEngine()
  }

  /** Returns a reason key when the required engine for a new session is not ready. */
  const newSessionBlockedByEngine = computed((): string | null => {
    const eng = (appSettings.settings?.default_engine ?? 'claude') as EngineId
    if (eng === 'claude' && !enginesStore.canRunClaude) return 'engines.tooltip.needsEngine'
    if (eng === 'codex' && !enginesStore.canRunCodex) return 'engines.tooltip.needsCodex'
    return null
  })

  // Launch a fetched run (fresh session, issue/PR or engine handoff) as a
  // conductor with `goal` as its first message — the only first-run path, since
  // every session is a conductor. It then streams here like any session; the
  // worker sidebar follows once its tree is selected. Callers MUST preflight the
  // budget (see `preflightBudget`) — this echoes the goal immediately.
  async function launchConductor(
    runId: string,
    goal: string,
    images: ImageAttachment[] = [],
    overrideBudget = false,
  ) {
    const engine = runsStore.runs.find(r => r.id === runId)?.engine || appSettings.settings?.default_engine || 'claude'
    currentRunId.value = runId
    const tr = transcriptRef.value
    tr?.restart()
    // Shown at once; the run's own record of it replaces it when it comes in.
    if (goal) {
      tr?.echoUser(goal, images)
      scrollOutputToBottom()
    }
    follow.onSend() // scroll to bottom and follow the conductor's response
    // effectiveEngine is a computed from currentRun.engine — no explicit sync needed.
    setLocalRunStatus(runId, 'running', engine)
    await live.activate(runId, projectId.value)
    try {
      await conductorStore.start(runId, goal, {
        maxWorkers: conductorMaxWorkers.value,
        permissionModeOverride: resolvePermissionMode(
          permissionMode.value,
          appSettings.settings?.default_permission_mode,
        ),
        images,
        overrideBudget,
      })
    } catch (e) {
      // The launch never happened, so the DB row is still 'fetched'. Re-sync the
      // local status from the DB (not a guessed 'failed') so the next send takes
      // the launch path again instead of trying to resume a run that never ran.
      void reportLocalLine(runId, `Error: ${String(e)}`)
      try {
        await runsStore.refreshMeta(projectId.value)
      } catch { /* keep the local row; fall back to 'fetched' below */ }
      const dbStatus = runsStore.runs.find((r) => r.id === runId)?.status ?? 'fetched'
      live.setStatus(runId, dbStatus)
      setLocalRunStatus(runId, dbStatus)
      return
    }
    // start_conductor marked role='conductor' and derived the title from the goal.
    // Refresh in place (no `loading` flash) so History shows both immediately.
    await runsStore.refreshMeta(projectId.value)
    void conductorStore.select(runId)
  }

  // ── Cross-engine handoff (Claude ↔ Codex) ────────────────────────────────
  const handoffTarget = ref<string | null>(null)
  const handingOff = ref(false)
  // The engine to hand off to: shown only when the run has a conversation (started).
  const handoffEngine = computed(() => {
    if (!currentRun.value || currentStatus.value === 'fetched') return null
    return currentRun.value.engine === 'codex' ? 'claude' : 'codex'
  })

  function closeHandoffDialog() {
    handoffTarget.value = null
  }

  async function doHandoff(targetEngine: string) {
    if (!currentRunId.value || handingOff.value) return
    handingOff.value = true
    const sourceId = currentRunId.value
    const sourceEngine = currentRun.value?.engine || 'claude'
    try {
      // A live session can't be forked — stop it first, then continue on the new engine.
      if (currentStatus.value === 'running') {
        try { await runsStore.cancelRun(sourceId) } catch { /* best effort */ }
      }
      const override = await preflightBudget(targetEngine)
      if (override === null) return // over budget on the target engine — abort handoff start
      // Transcript is built server-side from the full run log (create_handoff_run_inner)
      // so the complete conversation history is always carried over, not just the
      // in-memory window the frontend has paged in.
      const { run, context_path } = await runsStore.createHandoffRun(sourceId, targetEngine)
      await runsStore.fetchRuns(projectId.value) // surface the new run in the sidebar
      const seed = t('run.handoffSeed', { engine: sourceEngine, path: context_path })
      await launchConductor(run.id, seed, [], override)
    } catch (e) {
      toast.error(t('run.handoffFailed', { error: String(e) }))
    } finally {
      handingOff.value = false
      handoffTarget.value = null
    }
  }

  // A failure only the UI saw goes into the run's log (and from there, or live,
  // into its transcript). Only a failed write falls back to a toast.
  async function reportLocalLine(runId: string, text: string) {
    const { shown, line } = await live.addLocalLine(runId, text)
    if (!shown) toast.error(line)
  }

  return {
    setLocalRunStatus,
    preflightBudget,
    handleStartRun,
    creatingSession,
    handleNewSession,
    newSessionBlockedByEngine,
    launchConductor,
    handoffTarget,
    handingOff,
    handoffEngine,
    closeHandoffDialog,
    doHandoff,
    reportLocalLine,
  }
}
