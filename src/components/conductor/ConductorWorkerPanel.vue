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
 * Row density is shared with History via uiLayout.listDensity.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { useNow } from '@vueuse/core'
import { ChevronLeft, ShieldQuestion } from 'lucide-vue-next'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useClaudeAccountsStore } from '@/stores/claudeAccounts'
import { useProjectsStore } from '@/stores/projects'
import { useRunsStore, runActivityAt, type RunRecord } from '@/stores/runs'
import { useUILayoutStore } from '@/stores/uiLayout'
import {
  compactSpan,
  formatRunTimestamp,
  relativeAge,
  runStatusColorClass,
  runStatusIcon,
  shortModelId,
} from '@/lib/runDisplay'
import type { ConductorWorker } from '@/stores/conductor'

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

// A worker (not the session itself) is the open run — offer a way back.
const viewingWorker = computed(
  () => !!props.activeWorkerId && props.activeWorkerId !== props.conductorRunId,
)
function isActive(w: ConductorWorker): boolean {
  return !!props.activeWorkerId && props.activeWorkerId === w.worker_id
}

const { t } = useI18n()
const live = useLiveRunsStore()
const claudeStore = useClaudeAccountsStore()
const runsStore = useRunsStore()
const projectsStore = useProjectsStore()
const uiLayout = useUILayoutStore()
const density = computed(() => uiLayout.listDensity)

// Ticks so a running worker's elapsed time and the relative ages stay fresh.
const now = useNow({ interval: 30_000 })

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

// Newest activity first, like the History list. The backend returns that
// order, but the detail is only re-read on membership events, so a worker
// that just finished a turn would stay where it was; sorting here on the live
// run records keeps the order current. Workers without a run record yet keep
// the backend's order, after the dated ones.
const sortedWorkers = computed(() => {
  const at = (w: ConductorWorker) => {
    const run = runById.value.get(w.worker_id)
    const ms = run ? new Date(runActivityAt(run)).getTime() : NaN
    return Number.isFinite(ms) ? ms : Number.NEGATIVE_INFINITY
  }
  return props.workers
    .map((w, i) => ({ w, i, t: at(w) }))
    .sort((a, b) => b.t - a.t || a.i - b.i)
    .map(x => x.w)
})

// The project each worker runs in. Highlighted when it isn't the session's own
// project, since such a worker never shows up in this project's History.
const conductorProjectId = computed(() =>
  props.conductorRunId ? runsStore.runMeta.get(props.conductorRunId)?.project_id ?? null : null,
)
function workerProjectName(w: ConductorWorker): string {
  return projectsStore.projects.find((p) => p.id === w.project_id)?.name ?? ''
}
function isOtherProject(w: ConductorWorker): boolean {
  return !!conductorProjectId.value && w.project_id !== conductorProjectId.value
}

// Same rules as RunView's runClaudeAccountLabel: only Claude workers with a
// known account get a badge; Codex / legacy runs show nothing.
function workerAccountLabel(w: ConductorWorker): string {
  if (w.engine !== 'claude' || !w.claude_account_id) return ''
  return claudeStore.accounts.find((a) => a.id === w.claude_account_id)?.label ?? ''
}
// Mirrors RunView's runModelLabel: persisted model, else the engine name.
function workerModelLabel(w: ConductorWorker): string {
  return w.model || w.engine
}
// "account · model" (model without its "claude-" prefix when `short`).
function workerAccountModel(w: ConductorWorker, short = true): string {
  const model = short ? shortModelId(workerModelLabel(w)) : workerModelLabel(w)
  const acc = workerAccountLabel(w)
  return acc ? `${acc} · ${model}` : model
}

function hasPending(workerId: string): boolean {
  return !!live.get(workerId)?.permissionQueue?.length
}
function shortId(id: string): string {
  return id.slice(0, 8)
}

// Mirror the History rows: a status-tinted icon that spins while running,
// instead of a separate status pill.
function isRunning(w: ConductorWorker): boolean {
  return w.status === 'running'
}
function statusTitle(w: ConductorWorker): string {
  const key = `common.status.${w.status}`
  const translated = t(key)
  return translated === key ? w.status : translated
}

// Row time: a running worker shows how long it has been running; a settled one
// shows the relative age of its last activity (same format as History).
function workerTime(w: ConductorWorker): string {
  const run = runById.value.get(w.worker_id)
  if (!run) return ''
  if (isRunning(w) && run.started_at) {
    return compactSpan(now.value.getTime() - new Date(run.started_at).getTime(), t('conductor.justStarted'))
  }
  return relativeAge(runActivityAt(run), t('run.relNow'), now.value.getTime())
}
function workerTimeTitle(w: ConductorWorker): string {
  const run = runById.value.get(w.worker_id)
  if (!run) return ''
  if (isRunning(w) && run.started_at) {
    return t('conductor.runningSince', { time: formatRunTimestamp(run.started_at) })
  }
  return `${t('run.lastActivity')}: ${formatRunTimestamp(runActivityAt(run))}`
}
function workerTitle(w: ConductorWorker): string {
  return w.title ?? shortId(w.worker_id)
}
// Compact/dense rows fold the full "account · model" (compact shows it
// shortened), the id and the full time into the tooltip.
function workerTooltip(w: ConductorWorker): string {
  const parts = [workerTitle(w), workerAccountModel(w, false)]
  const project = workerProjectName(w)
  if (project) parts.push(project)
  parts.push(shortId(w.worker_id))
  const time = workerTimeTitle(w)
  if (time) parts.push(time)
  return parts.join('\n')
}
</script>

<template>
  <div class="flex flex-1 min-h-0 flex-col overflow-hidden">
    <!-- Workers -->
    <div class="flex-1 min-h-0 overflow-y-auto">
      <!-- Viewing a worker in-place: a one-tap way back to the session's own
           stream, since the worker now fills the main view. -->
      <button
        v-if="viewingWorker"
        type="button"
        class="w-full flex items-center gap-1.5 px-3 py-2 border-b border-border/30 text-xs text-muted-foreground hover:text-foreground hover:bg-accent/40 transition-colors cursor-pointer"
        @click="emit('backToConductor')"
      >
        <ChevronLeft class="h-3.5 w-3.5 shrink-0" :stroke-width="2" />
        {{ t('conductor.backToConductor') }}
      </button>
      <p v-if="!workers.length" class="px-3 py-6 text-center text-[11px] text-muted-foreground">
        {{ t('conductor.noWorkers') }}
      </p>
      <div
        v-for="w in sortedWorkers"
        :key="w.worker_id"
        class="group relative border-b border-border/30 transition-colors"
        :class="isActive(w) ? 'bg-accent/60' : 'hover:bg-accent/40'"
      >
        <!-- Selected indicator bar, mirroring the History list's active row. -->
        <span v-if="isActive(w)" class="absolute left-0 inset-y-0 w-0.5 bg-primary" aria-hidden="true" />
        <button
          class="w-full text-left px-3 cursor-pointer focus:outline-none focus-visible:ring-1 focus-visible:ring-ring focus-visible:ring-inset"
          :class="density === 'comfortable' ? 'py-3' : density === 'compact' ? 'py-2' : 'py-1.5'"
          :title="density === 'comfortable' ? undefined : workerTooltip(w)"
          @click="emit('openSession', w.worker_id)"
          @contextmenu.prevent="emit('menu', w.worker_id, $event)"
        >
          <!-- Title line: status icon (spins while running) · title · pending
               marker · time (compact/dense). -->
          <div class="flex items-center" :class="density === 'comfortable' ? 'gap-2' : 'gap-1.5'">
            <component
              :is="runStatusIcon(w.status)"
              class="h-3.5 w-3.5 shrink-0"
              :class="[runStatusColorClass(w.status), { 'animate-spin': isRunning(w) }]"
              :stroke-width="1.75"
              :title="statusTitle(w)"
            />
            <span
              class="flex-1 min-w-0 truncate font-medium leading-tight"
              :class="density === 'dense' ? 'text-xs' : 'text-[13px]'"
              :title="density === 'comfortable' ? (w.title ?? w.worker_id) : undefined"
            >
              {{ workerTitle(w) }}
            </span>
            <!-- Animated attention marker: this worker is waiting for a
                 permission answer (mirrors the session rows' ping marker). -->
            <span
              v-if="hasPending(w.worker_id)"
              class="relative flex h-3.5 w-3.5 shrink-0 items-center justify-center text-primary"
              :title="t('conductor.needsPermission')"
            >
              <span class="absolute inset-0 animate-ping rounded-full bg-primary/30" />
              <ShieldQuestion class="relative h-3 w-3" :stroke-width="2" />
            </span>
            <!-- Dense has no meta line: flag a worker running in another project. -->
            <span
              v-if="density === 'dense' && isOtherProject(w) && workerProjectName(w)"
              class="shrink truncate max-w-[6rem] text-[10px] font-medium text-info"
            >{{ workerProjectName(w) }}</span>
            <span
              v-if="density !== 'comfortable'"
              class="shrink-0 font-mono text-[10px]"
              :class="isRunning(w) ? 'text-info/80' : 'text-muted-foreground/70'"
            >{{ workerTime(w) }}</span>
          </div>
          <!-- Compact: "project · account · model" (model without "claude-"). -->
          <p
            v-if="density === 'compact'"
            class="mt-0.5 pl-5 truncate text-[10px] leading-tight text-muted-foreground/70"
          >
            <span
              v-if="workerProjectName(w)"
              :class="isOtherProject(w) ? 'font-medium text-info' : undefined"
            >{{ workerProjectName(w) }} · </span>{{ workerAccountModel(w) }}
          </p>
          <!-- Comfortable meta: account + model badges + short id. -->
          <div
            v-else-if="density === 'comfortable'"
            class="mt-2 pl-6 pr-3 flex items-center gap-1.5 text-[10px] text-muted-foreground/70"
          >
            <span
              v-if="workerProjectName(w)"
              class="shrink-0 truncate max-w-[10rem] px-1.5 py-0.5 rounded text-[10px] font-medium tracking-wide"
              :class="isOtherProject(w) ? 'bg-info/10 text-info' : 'bg-muted/60 text-muted-foreground'"
              :title="workerProjectName(w)"
            >
              {{ workerProjectName(w) }}
            </span>
            <span
              v-if="workerAccountLabel(w)"
              class="shrink-0 truncate max-w-[10rem] px-1.5 py-0.5 rounded bg-primary/10 text-[10px] font-medium tracking-wide text-primary"
              :title="workerAccountLabel(w)"
            >
              {{ workerAccountLabel(w) }}
            </span>
            <span
              class="min-w-0 truncate px-1.5 py-0.5 rounded bg-muted/60 font-mono text-[10px] tracking-wide text-muted-foreground"
              :title="workerModelLabel(w)"
            >
              {{ workerModelLabel(w) }}
            </span>
            <span class="font-mono">{{ shortId(w.worker_id) }}</span>
          </div>
        </button>
      </div>
    </div>
  </div>
</template>
