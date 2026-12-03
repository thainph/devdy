/**
 * State of the conductor's workers for the session on screen (host feature
 * `conductor_workers`), shared by the status-line workers chip, the folded
 * chip row and the workers bottom sheet. Reads `conductorStore` via
 * {@link CONDUCTOR_STRIP_KEY}; call once per session view.
 */
import { computed, inject, watch } from 'vue'
import { clampMaxWorkers, stripRows, workerSummary } from '@/lib/remoteConductor'
import { CONDUCTOR_STRIP_KEY } from '../conductorStore'

export function useConductorWorkers() {
  const ctx = inject(CONDUCTOR_STRIP_KEY, null)

  const runId = computed(() => ctx?.activeRunId.value ?? null)
  const runInfo = computed(() => ctx?.runList.value.find((r) => r.id === runId.value) ?? null)
  /** The conductor whose worker is on screen. */
  const parentId = computed(() => (runId.value ? ctx?.store.state.parentOf[runId.value] ?? null : null))
  const view = computed(() => (runId.value ? ctx?.store.state.byConductor[runId.value] ?? null : null))
  const pendingIds = computed(() => ctx?.pendingRunIds.value ?? new Set<string>())
  const rows = computed(() => stripRows(view.value?.workers ?? [], pendingIds.value))
  const summary = computed(() => workerSummary(view.value?.workers ?? [], pendingIds.value))
  /** This run is a conductor with workers (not a worker itself). */
  const show = computed(() => !!ctx?.enabled.value && !parentId.value && rows.value.length > 0)

  // A top-level run that has (or just got) workers: list them; the Host keeps
  // the list live afterwards. Re-listed when its worker count moves.
  watch(
    () => [ctx?.enabled.value, runId.value, runInfo.value?.worker_count ?? 0] as const,
    ([enabled, id, count], prev) => {
      if (!enabled || !id || !ctx || parentId.value) return
      const known = ctx.store.state.byConductor[id]
      if (count > 0 && (!known || prev?.[1] !== id || prev?.[2] !== count)) ctx.store.list(id)
    },
    { immediate: true },
  )

  const parentTitle = computed(() => {
    const id = parentId.value
    if (!id) return ''
    const title = ctx?.runList.value.find((r) => r.id === id)?.title?.trim()
    return title || id.slice(0, 8)
  })

  const maxWorkers = computed(() => view.value?.maxWorkers ?? null)
  const maxBusy = computed(() => !!runId.value && !!ctx?.store.state.busy[`max:${runId.value}`])
  function stepMax(delta: number): void {
    const id = runId.value
    const cur = maxWorkers.value
    if (!id || cur === null || !ctx) return
    const next = clampMaxWorkers(cur + delta)
    if (next !== cur) void ctx.store.setMaxWorkers(id, next)
  }

  function isBusy(workerId: string): boolean {
    return !!ctx?.store.state.busy[workerId]
  }
  async function stop(workerId: string): Promise<boolean> {
    const id = runId.value
    if (!id || !ctx) return false
    return ctx.store.cancel(id, workerId)
  }
  function open(id: string): void {
    ctx?.open(id)
  }

  const error = computed(() => ctx?.store.state.error ?? null)
  const enabled = computed(() => !!ctx?.enabled.value)

  return {
    enabled, runId, parentId, parentTitle, rows, summary, show,
    maxWorkers, maxBusy, stepMax, isBusy, stop, open, error,
  }
}

export type ConductorWorkers = ReturnType<typeof useConductorWorkers>
