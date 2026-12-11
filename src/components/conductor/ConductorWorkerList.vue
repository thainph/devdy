<script setup lang="ts">
/**
 * The worker rows of a session's Worker side panel, props only: the desktop
 * feeds it from its stores (ConductorWorkerPanel), the Remote Control web
 * session pane from the wire. `items` come in display order.
 *
 * Clicking a worker opens that worker's own session in place; a "back to
 * session" row returns to the session itself while a worker is open.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import { useNow } from '@vueuse/core'
import { ChevronLeft, Pin, ShieldQuestion } from 'lucide-vue-next'
import {
  compactSpan,
  formatRunTimestamp,
  relativeAge,
  runStatusColorClass,
  runStatusIcon,
  shortModelId,
} from '@/lib/runDisplay'
import type { ConductorWorkerItem } from '@/lib/conductorWorkerList'

const props = defineProps<{
  items: ConductorWorkerItem[]
  /** The run currently shown in the main view — highlights that worker's row. */
  activeWorkerId?: string | null
  /** The session this panel is anchored to (used to detect "viewing a worker"). */
  conductorRunId?: string | null
  /** Row density, shared with History. */
  density: string
}>()
const emit = defineEmits<{
  openSession: [runId: string]
  backToConductor: []
  /** Right-click (or Menu key / Shift+F10) on a worker. */
  menu: [runId: string, e: MouseEvent]
}>()

// A worker (not the session itself) is the open run — offer a way back.
const viewingWorker = computed(
  () => !!props.activeWorkerId && props.activeWorkerId !== props.conductorRunId,
)
function isActive(w: ConductorWorkerItem): boolean {
  return !!props.activeWorkerId && props.activeWorkerId === w.id
}

const { t } = useI18n()

// Ticks so a running worker's elapsed time and the relative ages stay fresh.
const now = useNow({ interval: 30_000 })

// Mirrors RunView's runModelLabel: persisted model, else the engine name.
function workerModelLabel(w: ConductorWorkerItem): string {
  return w.model || w.engine
}
// "account · model" (model without its "claude-" prefix when `short`).
function workerAccountModel(w: ConductorWorkerItem, short = true): string {
  const model = short ? shortModelId(workerModelLabel(w)) : workerModelLabel(w)
  const acc = w.accountLabel
  return acc ? `${acc} · ${model}` : model
}

function shortId(id: string): string {
  return id.slice(0, 8)
}

// Mirror the History rows: a status-tinted icon that spins while running,
// instead of a separate status pill.
function isRunning(w: ConductorWorkerItem): boolean {
  return w.status === 'running'
}
function statusTitle(w: ConductorWorkerItem): string {
  const key = `common.status.${w.status}`
  const translated = t(key)
  return translated === key ? w.status : translated
}

// Row time: a running worker shows how long it has been running; a settled one
// shows the relative age of its last activity (same format as History).
function workerTime(w: ConductorWorkerItem): string {
  if (w.activityAt == null) return ''
  if (isRunning(w) && w.startedAt) {
    return compactSpan(now.value.getTime() - new Date(w.startedAt).getTime(), t('conductor.justStarted'))
  }
  return relativeAge(w.activityAt, t('run.relNow'), now.value.getTime())
}
function workerTimeTitle(w: ConductorWorkerItem): string {
  if (w.activityAt == null) return ''
  if (isRunning(w) && w.startedAt) {
    return t('conductor.runningSince', { time: formatRunTimestamp(w.startedAt) })
  }
  return `${t('run.lastActivity')}: ${formatRunTimestamp(w.activityAt)}`
}
function workerTitle(w: ConductorWorkerItem): string {
  return w.title ?? shortId(w.id)
}
// Compact/dense rows fold the full "account · model" (compact shows it
// shortened), the id and the full time into the tooltip.
function workerTooltip(w: ConductorWorkerItem): string {
  const parts = [workerTitle(w), workerAccountModel(w, false)]
  if (w.projectName) parts.push(w.projectName)
  parts.push(shortId(w.id))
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
      <p v-if="!items.length" class="px-3 py-6 text-center text-meta text-muted-foreground">
        {{ t('conductor.noWorkers') }}
      </p>
      <div
        v-for="w in items"
        :key="w.id"
        class="group relative border-b border-border/30 transition-colors"
        :class="isActive(w) ? 'bg-accent/60' : 'hover:bg-accent/40'"
      >
        <!-- Selected indicator bar, mirroring the History list's active row. -->
        <span v-if="isActive(w)" class="absolute left-0 inset-y-0 w-0.5 bg-primary" aria-hidden="true" />
        <button
          class="w-full text-left px-3 cursor-pointer focus:outline-none focus-visible:ring-1 focus-visible:ring-ring focus-visible:ring-inset"
          :class="density === 'comfortable' ? 'py-3.5' : density === 'compact' ? 'py-2.5' : 'py-1.5'"
          :title="density === 'comfortable' ? undefined : workerTooltip(w)"
          @click="emit('openSession', w.id)"
          @contextmenu.prevent="emit('menu', w.id, $event)"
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
              :class="density === 'dense' ? 'text-xs' : 'text-body'"
              :title="density === 'comfortable' ? (w.title ?? w.id) : undefined"
            >
              {{ workerTitle(w) }}
            </span>
            <!-- Animated attention marker: this worker is waiting for a
                 permission answer (mirrors the session rows' ping marker). -->
            <span
              v-if="w.pending"
              class="relative flex h-3.5 w-3.5 shrink-0 items-center justify-center text-primary"
              :title="t('conductor.needsPermission')"
            >
              <span class="absolute inset-0 animate-ping rounded-full bg-primary/30" />
              <ShieldQuestion class="relative h-3 w-3" :stroke-width="2" />
            </span>
            <!-- Dense has no meta line: flag a worker running in another project. -->
            <span
              v-if="density === 'dense' && w.otherProject && w.projectName"
              class="shrink truncate max-w-[6rem] text-2xs font-medium text-info"
            >{{ w.projectName }}</span>
            <span
              v-if="density !== 'comfortable'"
              class="shrink-0 font-mono text-2xs"
              :class="isRunning(w) ? 'text-info/80' : 'text-subtle-foreground'"
            >{{ workerTime(w) }}</span>
          </div>
          <!-- Compact: "project · account · model" (model without "claude-"). -->
          <p
            v-if="density === 'compact'"
            class="mt-0.5 pl-5 truncate text-2xs leading-tight text-subtle-foreground"
          >
            <span
              v-if="w.projectName"
              :class="w.otherProject ? 'font-medium text-info' : undefined"
            >{{ w.projectName }} · </span>{{ workerAccountModel(w) }}
          </p>
          <!-- Comfortable meta: account + model badges + short id. -->
          <div
            v-else-if="density === 'comfortable'"
            class="mt-2 pl-6 pr-3 flex items-center gap-1.5 text-2xs text-subtle-foreground"
          >
            <span
              v-if="w.projectName"
              class="shrink-0 truncate max-w-[10rem] px-1.5 py-0.5 rounded text-2xs font-medium tracking-wide"
              :class="w.otherProject ? 'bg-info/10 text-info' : 'bg-muted/60 text-muted-foreground'"
              :title="w.projectName"
            >
              {{ w.projectName }}
            </span>
            <span
              v-if="w.accountLabel"
              class="shrink-0 truncate max-w-[10rem] px-1.5 py-0.5 rounded bg-primary/10 text-2xs font-medium tracking-wide text-primary"
              :title="w.accountLabel"
            >
              {{ w.accountLabel }}
            </span>
            <span
              class="min-w-0 truncate px-1.5 py-0.5 rounded bg-muted/60 font-mono text-2xs tracking-wide text-muted-foreground"
              :title="workerModelLabel(w)"
            >
              {{ workerModelLabel(w) }}
            </span>
            <span
              v-if="w.model_pin"
              class="shrink-0 flex items-center gap-0.5 px-1 py-0.5 rounded bg-primary/10 font-mono text-2xs text-primary"
              :title="w.model_pin"
            >
              <Pin class="h-2.5 w-2.5" :stroke-width="2" />
              {{ w.model_pin }}
            </span>
            <span class="font-mono">{{ shortId(w.id) }}</span>
          </div>
        </button>
      </div>
    </div>
  </div>
</template>
