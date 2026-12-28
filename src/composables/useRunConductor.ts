// A conductor is just a session that also drives worker runs. When the open
// run is one (or is a worker of one, or a fresh session not launched yet), the
// worker sidebar shows its workers and the concurrent-worker cap.
import { computed, ref, watch, type Ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRunsStore } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useConductorStore } from '@/stores/conductor'
import { useToast } from '@/composables/useToast'
import { conductorsWithRunningWorker } from '@/lib/conductorRunning'

export function useRunConductor(deps: {
  currentRunId: Readonly<Ref<string | null>>
  currentStatus: Readonly<Ref<string>>
  projectId: Readonly<Ref<string>>
}) {
  const { currentRunId, currentStatus, projectId } = deps
  const { t } = useI18n()
  const { toast } = useToast()
  const runsStore = useRunsStore()
  const live = useLiveRunsStore()
  const conductorStore = useConductorStore()

  // ── Conductor ──────────────────────────────────────────────────────────────
  // A conductor is just this session that also drives worker runs. When the open
  // run is one, we show the worker sidebar. The conductor store tracks the worker
  // tree event-driven (membership + timeline); per-worker *status* comes live from
  // the `liveRuns` store, so a worker flipping running→done updates instantly
  // without any backend round-trip.
  const isConductor = computed(() => !!conductorStore.detail?.session)
  const conductorWorkers = computed(() =>
    (conductorStore.detail?.workers ?? []).map((w) => ({
      ...w,
      // Prefer the live status (from run:activated/run:done events, or the final
      // one remembered once its light state was let go); fall back to the
      // spawn-time snapshot only for workers liveRuns never saw.
      status: live.statusOf(w.worker_id) ?? w.status,
    })),
  )
  // Bulk engine/model/account for every worker of this conductor (the worker
  // panel's ⋯ menu opens WorkerBulkSettingsModal, which applies + reports).
  const workerSettingsOpen = ref(false)
  async function onWorkerSettingsApplied() {
    await Promise.all([conductorStore.refreshDetail(), runsStore.refreshMeta(projectId.value)])
  }
  // The conductor's concurrent-worker cap (set at launch, editable live from the
  // sidebar header). Shown next to the live worker count so the user sees headroom
  // at a glance. (Distinct from `conductorMaxWorkers`, the launch default applied
  // when a fresh session sends its first message.)
  const conductorWorkerCap = computed(() => conductorStore.detail?.session?.max_workers ?? 0)
  // The conductor the worker panel is anchored to for the open run: the run itself
  // when it's a conductor, otherwise its parent conductor when the open run is a
  // worker (so viewing a worker in-place keeps the panel + its sibling list alive).
  // Falls back to the run's own id for ordinary sessions (store self-clears those).
  const conductorAnchorId = computed<string | null>(() => {
    const id = currentRunId.value
    if (!id) return null
    const meta = runsStore.runMeta.get(id) ?? runsStore.runs.find((r) => r.id === id)
    return meta?.conductor_run_id ?? id
  })
  // The worker count also reads the run list (stable across session switches),
  // so the side panel's default doesn't flip while the new detail is loading.
  const anchorWorkerCount = computed(() => {
    const id = conductorAnchorId.value
    const fromRuns = id ? runsStore.runs.filter((r) => r.conductor_run_id === id).length : 0
    return Math.max(conductorWorkers.value.length, fromRuns)
  })

  // Conductor ids that currently have at least one worker streaming. A conductor's
  // own status can be 'done' (it finished planning) while its workers keep running,
  // so we surface the running state on the parent row too — its icon stays the live
  // spinner until every worker settles. Worker status comes live from liveRuns,
  // falling back to the DB snapshot for workers liveRuns isn't tracking.
  // `runs` holds only the on-screen project; a worker spawned into another project
  // (todo_id / pr / project) is only in the cross-project `runMeta` cache, which
  // `run:activated` fills for every new worker (App.vue).
  const conductorIdsWithRunningWorker = computed(() =>
    conductorsWithRunningWorker([runsStore.runs, runsStore.runMeta.values()], live.statusOf),
  )

  // ── Worker-cap editing (sidebar header) ─────────────────────────────────────
  // Two states share one editor:
  //  • pre-launch (a fresh session / issue / PR not yet started) — the cap edits the
  //    local `conductorMaxWorkers` ref that seeds the launch; no backend row exists.
  //  • running/finished conductor — the cap is raised/lowered live: the backend
  //    clamps to [1,100], persists it, and the next session_spawn enforces it.
  // The draft is a separate ref so the 2s detail poll can't clobber it mid-edit.
  const savingWorkerCap = ref(false)
  /** The ⋯ menu's −/+ stepper: shown at once, applied once the clicks settle. */
  const workerCapDraft = ref(0)
  const workerCapPending = ref(false)
  let workerCapTimer: ReturnType<typeof setTimeout> | null = null
  const shownWorkerCap = computed(() => (workerCapPending.value ? workerCapDraft.value : effectiveWorkerCap.value))
  function stepWorkerCap(delta: number) {
    workerCapDraft.value = Math.min(100, Math.max(1, (shownWorkerCap.value || 1) + delta))
    workerCapPending.value = true
    if (workerCapTimer) clearTimeout(workerCapTimer)
    workerCapTimer = setTimeout(() => {
      workerCapTimer = null
      void applyWorkerCap(workerCapDraft.value)
    }, 400)
  }
  async function applyWorkerCap(next: number) {
    try {
      // Pre-launch conductor: no session row yet, so just remember the launch cap.
      if (!isConductor.value) {
        conductorMaxWorkers.value = next
        return
      }
      // Target the anchored conductor — the open run may be one of its workers.
      const id = conductorStore.selectedId
      if (!id || next === conductorWorkerCap.value) return
      savingWorkerCap.value = true
      try {
        await conductorStore.setMaxWorkers(id, next)
      } catch (e) {
        toast.error(t('conductor.setMaxWorkersFailed', { error: String(e) }))
      } finally {
        savingWorkerCap.value = false
      }
    } finally {
      if (!workerCapTimer) workerCapPending.value = false
    }
  }

  // Every session is a conductor: any fetched (never-started) run — a fresh
  // session or a fetched issue/PR — launches through conductorStore.start on its
  // first message. `conductorMaxWorkers` is the launch-time cap, editable from the
  // worker sidebar before the goal is sent.
  const conductorMaxWorkers = ref(10)

  // The OPEN run is a pre-launch conductor. We surface the worker sidebar in this
  // state too so the user can set the worker limit BEFORE sending the goal.
  const pendingConductor = computed(
    () => !!currentRunId.value && !isConductor.value && currentStatus.value === 'fetched',
  )
  // Show the worker sidebar for a live conductor OR a pending (pre-launch) one.
  const showWorkerPanel = computed(() => isConductor.value || pendingConductor.value)
  // Cap shown/edited in the header: the persisted live cap once launched, else the
  // local launch-time ref.
  const effectiveWorkerCap = computed(() =>
    isConductor.value ? conductorWorkerCap.value : conductorMaxWorkers.value,
  )

  // Point the conductor store at the conductor anchoring the open run (itself if it
  // IS a conductor, else its parent conductor when viewing a worker in-place); it
  // self-clears when the run is a normal session. Watching the anchor — not the raw
  // run id — means hopping between a conductor's workers keeps the same panel.
  watch(conductorAnchorId, (id) => {
    void conductorStore.select(id ?? null)
  }, { immediate: true })
  // Keep worker permission prompts flowing: listen to each running worker so its
  // queue populates (and the sidebar's ⚠ flag lights up) even before it's opened.
  watch(conductorWorkers, (ws) => {
    for (const w of ws) {
      if (w.status === 'running') {
        void live.startListening(w.worker_id, projectId.value)
      }
    }
  }, { immediate: true })

  return {
    conductorWorkers,
    workerSettingsOpen,
    onWorkerSettingsApplied,
    conductorAnchorId,
    anchorWorkerCount,
    conductorIdsWithRunningWorker,
    savingWorkerCap,
    shownWorkerCap,
    stepWorkerCap,
    conductorMaxWorkers,
    pendingConductor,
    showWorkerPanel,
  }
}
