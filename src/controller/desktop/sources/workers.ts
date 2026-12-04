/**
 * The web RunPane's Worker panel data (host feature `conductor_workers`): the
 * workers of the conductor anchoring the run on screen — the run itself, or
 * its conductor while one of its workers is open — over the controller's
 * conductor store, as the desktop RunView anchors its worker panel.
 *
 * Every launched session is a conductor on the Host, so the pane lists the
 * workers of each top-level run it opens (`conductor_workers_list`, kept live
 * by the Host afterwards); the panel shows once the Host says the run has a
 * conductor session (`max_workers` not null), workers or not.
 *
 * The worker limit steps like the desktop's: shown at once, applied once the
 * clicks settle (`conductor_set_max_workers`, the Host clamps it).
 */
import { computed, onBeforeUnmount, ref, watch, type Ref } from 'vue'
import { clampMaxWorkers } from '@/lib/remoteConductor'
import { webWorkerItems, workersFailed } from '@/lib/remoteDesktop/workerRows'
import { hostHas } from '../../protocol'
import type { ControllerSession } from '../../session'

export interface WorkerSourceOptions {
  /** The run the pane shows. */
  runId: Readonly<Ref<string | null>>
}

export function createWorkerSource(session: ControllerSession, opts: WorkerSourceOptions) {
  const st = session.runStore.state
  const conductors = session.conductorStore
  const cs = conductors.state
  const enabled = computed(() => hostHas(session.hostFeatures.value, 'conductor_workers'))

  /** The conductor the panel is anchored to. */
  const anchorId = computed(() => {
    const id = opts.runId.value
    return id ? (cs.parentOf[id] ?? id) : null
  })
  const runInfo = computed(() => st.runList.find((r) => r.id === anchorId.value) ?? null)
  const view = computed(() => (anchorId.value ? (cs.byConductor[anchorId.value] ?? null) : null))

  // A launched top-level run: list its workers (re-listed when its worker
  // count moves, as the phone's strip does). A never-started run has no
  // conductor session yet.
  watch(
    () => [enabled.value, anchorId.value, runInfo.value?.status, runInfo.value?.worker_count ?? 0] as const,
    ([on, id, status, count], prev) => {
      if (!on || !id || !runInfo.value || status === 'fetched') return
      if (!cs.byConductor[id] || prev?.[1] !== id || prev?.[3] !== count) conductors.list(id)
    },
    { immediate: true },
  )

  const show = computed(() => enabled.value && !!view.value && view.value.maxWorkers !== null)

  const pendingRunIds = computed(() => new Set(Object.keys(st.pendingByRun)))
  const items = computed(() => {
    const v = view.value
    if (!v) return []
    return webWorkerItems(v.workers, {
      pendingRunIds: pendingRunIds.value,
      projectName: (id) => st.projectList.find((p) => p.id === id)?.name ?? '',
      conductorProjectId: runInfo.value?.project_id ?? null,
    })
  })
  const failed = computed(() => workersFailed(items.value))

  // ── worker limit ────────────────────────────────────────────────────────────
  const capDraft = ref(0)
  const capPending = ref(false)
  let capTimer: ReturnType<typeof setTimeout> | null = null
  const cap = computed(() => (capPending.value ? capDraft.value : (view.value?.maxWorkers ?? 0)))
  const savingCap = computed(() => !!anchorId.value && !!cs.busy[`max:${anchorId.value}`])
  function stepCap(delta: number): void {
    const id = anchorId.value
    if (!id || !show.value) return
    capDraft.value = clampMaxWorkers((cap.value || 1) + delta)
    capPending.value = true
    if (capTimer) clearTimeout(capTimer)
    capTimer = setTimeout(() => {
      capTimer = null
      const next = capDraft.value
      const done = () => {
        if (!capTimer) capPending.value = false
      }
      if (next === view.value?.maxWorkers) return done()
      void conductors.setMaxWorkers(id, next).then(done)
    }, 400)
  }
  watch(anchorId, () => {
    if (capTimer) clearTimeout(capTimer)
    capTimer = null
    capPending.value = false
  })
  onBeforeUnmount(() => {
    if (capTimer) clearTimeout(capTimer)
  })

  return { anchorId, show, items, failed, cap, savingCap, stepCap }
}
