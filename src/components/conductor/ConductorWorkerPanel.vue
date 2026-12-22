<script setup lang="ts">
/**
 * Worker list of a session — the only orchestration-specific UI. It is the body
 * of the run viewer's Worker side panel and lists the workers (with a "needs
 * permission" flag). Everything else about the session is just the normal
 * session screen.
 *
 * Clicking a worker opens that worker's own session IN-PLACE (it is an ordinary
 * run), replacing the main view in the current window while this panel stays put.
 * A "back to session" row returns the main view to the session itself.
 *
 * This resolves the workers against the app's stores; the rows themselves are
 * ConductorWorkerList (props only, shared with the Remote Control web client).
 * Row density is shared with History via uiLayout.listDensity.
 */
import { computed } from 'vue'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useProjectsStore } from '@/stores/projects'
import { useRunsStore, runActivityAt, type RunRecord } from '@/stores/runs'
import { useUILayoutStore } from '@/stores/uiLayout'
import { sortByActivity, type ConductorWorkerItem } from '@/lib/conductorWorkerList'
import type { ConductorWorker } from '@/stores/conductor'
import ConductorWorkerList from './ConductorWorkerList.vue'

const props = defineProps<{
  workers: ConductorWorker[]
  /** The run currently shown in the main view — highlights that worker's row. */
  activeWorkerId?: string | null
  /** The session this panel is anchored to (used to detect "viewing a worker"). */
  conductorRunId?: string | null
}>()
const emit = defineEmits<{
  openSession: [runId: string]
  backToConductor: []
  /** Right-click (or Menu key / Shift+F10) on a worker: the parent opens the
   * same run menu as a History row. */
  menu: [runId: string, e: MouseEvent]
}>()

const live = useLiveRunsStore()
const claudeStore = useClaudeAccountsStore()
const runsStore = useRunsStore()
const projectsStore = useProjectsStore()
const uiLayout = useUILayoutStore()

// Worker run rows (for started/last-activity times), keyed by run id. A worker
// in another project isn't in the on-screen `runs` list — read the meta cache.
const runById = computed(() => {
  const map = new Map<string, RunRecord>()
  for (const r of runsStore.runs) map.set(r.id, r)
  for (const w of props.workers) {
    const meta = runsStore.runMeta.get(w.worker_id)
    if (meta && !map.has(w.worker_id)) map.set(w.worker_id, meta)
  }
  return map
})

// The project each worker runs in. Highlighted when it isn't the session's own
// project, since such a worker never shows up in this project's History.
const conductorProjectId = computed(() =>
  props.conductorRunId ? runsStore.runMeta.get(props.conductorRunId)?.project_id ?? null : null,
)

// Same rules as RunView's runClaudeAccountLabel: only Claude workers with a
// known account get a badge; Codex / legacy runs show nothing.
function workerAccountLabel(w: ConductorWorker): string {
  if (w.engine !== 'claude' || !w.claude_account_id) return ''
  return claudeStore.accounts.find((a) => a.id === w.claude_account_id)?.label ?? ''
}

// Newest activity first, like the History list. The backend returns that
// order, but the detail is only re-read on membership events, so a worker
// that just finished a turn would stay where it was; sorting here on the live
// run records keeps the order current. Workers without a run record yet keep
// the backend's order, after the dated ones.
const items = computed<ConductorWorkerItem[]>(() =>
  sortByActivity(props.workers, (w) => {
    const run = runById.value.get(w.worker_id)
    return run ? new Date(runActivityAt(run)).getTime() : NaN
  }, (w) => w.status === 'running').map((w) => {
    const run = runById.value.get(w.worker_id)
    return {
      id: w.worker_id,
      title: w.title,
      status: w.status,
      engine: w.engine,
      model: w.model,
      model_pin: w.model_pin ?? null,
      accountLabel: workerAccountLabel(w),
      projectName: projectsStore.projects.find((p) => p.id === w.project_id)?.name ?? '',
      otherProject: !!conductorProjectId.value && w.project_id !== conductorProjectId.value,
      pending: !!live.get(w.worker_id)?.permissionQueue?.length,
      startedAt: run?.started_at ?? null,
      activityAt: run ? runActivityAt(run) : null,
    }
  }),
)
</script>

<template>
  <ConductorWorkerList
    :items="items"
    :active-worker-id="activeWorkerId"
    :conductor-run-id="conductorRunId"
    :density="uiLayout.listDensity"
    @open-session="emit('openSession', $event)"
    @back-to-conductor="emit('backToConductor')"
    @menu="(id, e) => emit('menu', id, e)"
  />
</template>
