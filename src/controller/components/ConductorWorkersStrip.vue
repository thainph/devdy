<script setup lang="ts">
/**
 * Workers strip of a conductor session (host feature `conductor_workers`) —
 * the phone's version of the desktop Worker side panel, mounted under the
 * session header:
 *
 *  - one row per worker: status dot, "role · title", model pill, an
 *    "awaiting approval" pill when it is blocked on a prompt;
 *  - tap opens the worker's own session; long-press (or ⋯) offers Stop;
 *  - collapsible (remembered on this device); expanded it also edits the
 *    conductor's max workers.
 *
 * On a worker's own session it shows one row leading back to its conductor.
 * State comes from `conductorStore` via {@link CONDUCTOR_STRIP_KEY}, so the
 * session screen only mounts it.
 */
import { computed, inject, onUnmounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronDown, ChevronLeft, ChevronUp, Minus, MoreHorizontal, Plus, Square } from 'lucide-vue-next'
import {
  clampMaxWorkers,
  modelPill,
  stripRows,
  workerLabel,
  workerSummary,
  MAX_MAX_WORKERS,
  MIN_MAX_WORKERS,
} from '@/lib/remoteConductor'
import { CONDUCTOR_STRIP_KEY } from '../conductorStore'

const ctx = inject(CONDUCTOR_STRIP_KEY, null)
const { t } = useI18n()

const runId = computed(() => ctx?.activeRunId.value ?? null)
const runInfo = computed(() => ctx?.runList.value.find((r) => r.id === runId.value) ?? null)
/** The conductor whose worker is on screen. */
const parentId = computed(() => (runId.value ? ctx?.store.state.parentOf[runId.value] ?? null : null))
const view = computed(() => (runId.value ? ctx?.store.state.byConductor[runId.value] ?? null : null))
const pendingIds = computed(() => ctx?.pendingRunIds.value ?? new Set<string>())
const rows = computed(() => stripRows(view.value?.workers ?? [], pendingIds.value))
const summary = computed(() => workerSummary(view.value?.workers ?? [], pendingIds.value))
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

// ── collapse (remembered per device) ─────────────────────────────────────────
const COLLAPSE_KEY = 'devdy.controller.workersCollapsed'
function readCollapsed(): boolean {
  try {
    return localStorage.getItem(COLLAPSE_KEY) === '1'
  } catch {
    return false
  }
}
const collapsed = ref(readCollapsed())
function toggle(): void {
  collapsed.value = !collapsed.value
  menuFor.value = null
  try {
    localStorage.setItem(COLLAPSE_KEY, collapsed.value ? '1' : '0')
  } catch {
    // Storage unavailable: the choice lasts for this visit only.
  }
}

// ── row actions: tap opens, long-press / ⋯ shows Stop ────────────────────────
const menuFor = ref<string | null>(null)
const LONG_PRESS_MS = 500
let pressTimer: ReturnType<typeof setTimeout> | null = null
let longPressed = false
function clearPress(): void {
  if (pressTimer) clearTimeout(pressTimer)
  pressTimer = null
}
function onPressStart(id: string): void {
  longPressed = false
  clearPress()
  pressTimer = setTimeout(() => {
    longPressed = true
    menuFor.value = id
  }, LONG_PRESS_MS)
}
function onRowClick(id: string): void {
  clearPress()
  // The long-press already opened the menu; its release is not a tap.
  if (longPressed) {
    longPressed = false
    return
  }
  ctx?.open(id)
}
function toggleMenu(id: string): void {
  menuFor.value = menuFor.value === id ? null : id
}
onUnmounted(clearPress)
watch(runId, () => (menuFor.value = null))

async function stop(workerId: string): Promise<void> {
  const id = runId.value
  if (!id || !ctx) return
  if (await ctx.store.cancel(id, workerId)) menuFor.value = null
}

// ── max workers ──────────────────────────────────────────────────────────────
const maxWorkers = computed(() => view.value?.maxWorkers ?? null)
const maxBusy = computed(() => !!runId.value && !!ctx?.store.state.busy[`max:${runId.value}`])
function stepMax(delta: number): void {
  const id = runId.value
  const cur = maxWorkers.value
  if (!id || cur === null || !ctx) return
  const next = clampMaxWorkers(cur + delta)
  if (next !== cur) void ctx.store.setMaxWorkers(id, next)
}

const error = computed(() => ctx?.store.state.error ?? null)

function statusLabel(status: string): string {
  const key = `controller.conductor.status.${status}`
  return t(key) === key ? status : t(key)
}
function dotClass(status: string, awaiting: boolean): string {
  if (awaiting) return 'bg-warning'
  switch (status) {
    case 'running':
      return 'bg-success animate-pulse'
    case 'failed':
      return 'bg-destructive'
    default:
      return 'bg-subtle-foreground/60'
  }
}

const pill = 'shrink-0 rounded-full border border-border/70 px-1.5 py-px text-2xs leading-4'
</script>

<template>
  <!-- A worker's own session: one row back to its conductor. -->
  <button
    v-if="ctx?.enabled.value && parentId"
    class="mx-2.5 mt-1.5 shrink-0 flex items-center gap-1.5 rounded-xl border border-border/60 bg-card/70 px-2.5 py-1.5 text-left text-xs text-muted-foreground hover:bg-accent transition-colors cursor-pointer"
    :title="t('controller.conductor.backToConductor')"
    @click="ctx.open(parentId)"
  >
    <ChevronLeft class="h-3.5 w-3.5 shrink-0" :stroke-width="2" />
    <span class="min-w-0 flex-1 truncate">{{ t('controller.conductor.workerOf', { name: parentTitle }) }}</span>
  </button>

  <section
    v-else-if="show"
    class="mx-2.5 mt-1.5 shrink-0 rounded-xl border border-border/60 bg-card/70 text-xs shadow-sm"
  >
    <!-- Header: counts + collapse -->
    <button
      class="flex w-full items-center gap-1.5 px-2.5 py-1.5 text-left cursor-pointer"
      :aria-expanded="!collapsed"
      :title="collapsed ? t('controller.conductor.expand') : t('controller.conductor.collapse')"
      @click="toggle"
    >
      <span class="font-medium">{{ t('controller.conductor.workers') }}</span>
      <span class="text-muted-foreground">
        {{
          maxWorkers !== null
            ? t('controller.conductor.summary', { running: summary.running, max: maxWorkers })
            : t('controller.conductor.summaryNoCap', { running: summary.running })
        }}
      </span>
      <span v-if="summary.awaiting" :class="[pill, 'border-warning/50 text-warning']">
        {{ t('controller.conductor.summaryWaiting', { count: summary.awaiting }) }}
      </span>
      <span class="flex-1" />
      <ChevronDown v-if="collapsed" class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="2" />
      <ChevronUp v-else class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="2" />
    </button>

    <template v-if="!collapsed">
      <ul class="max-h-[30dvh] overflow-auto border-t border-border/40">
        <li v-for="w in rows" :key="w.id" class="border-b border-border/30 last:border-b-0">
          <div class="flex items-center">
            <button
              class="flex min-w-0 flex-1 items-center gap-1.5 px-2.5 py-1.5 text-left select-none cursor-pointer hover:bg-accent/60 transition-colors"
              :title="t('controller.conductor.open')"
              @pointerdown="onPressStart(w.id)"
              @pointerup="clearPress"
              @pointerleave="clearPress"
              @pointercancel="clearPress"
              @contextmenu.prevent="menuFor = w.id"
              @click="onRowClick(w.id)"
            >
              <span class="h-2 w-2 shrink-0 rounded-full" :class="dotClass(w.status, w.awaiting)" />
              <b class="min-w-0 flex-1 truncate font-semibold">{{ workerLabel(w) }}</b>
              <span v-if="w.awaiting" :class="[pill, 'border-warning/50 text-warning']">
                {{ t('controller.conductor.awaiting') }}
              </span>
              <span v-else-if="w.status !== 'running'" :class="[pill, 'text-muted-foreground']">
                {{ statusLabel(w.status) }}
              </span>
              <span :class="[pill, 'text-muted-foreground max-w-[7rem] truncate']">{{ modelPill(w) }}</span>
            </button>
            <button
              class="shrink-0 px-2 py-1.5 text-muted-foreground hover:text-foreground cursor-pointer"
              :aria-label="t('controller.conductor.actions')"
              :aria-expanded="menuFor === w.id"
              @click="toggleMenu(w.id)"
            >
              <MoreHorizontal class="h-3.5 w-3.5" :stroke-width="2" />
            </button>
          </div>
          <!-- Row actions (long-press or ⋯) -->
          <div v-if="menuFor === w.id" class="flex items-center gap-2 px-2.5 pb-1.5">
            <button
              class="rounded-lg border border-border px-2.5 py-1 text-xs hover:bg-accent cursor-pointer"
              @click="menuFor = null; ctx?.open(w.id)"
            >
              {{ t('controller.conductor.open') }}
            </button>
            <button
              v-if="w.status === 'running'"
              class="inline-flex items-center gap-1 rounded-lg border border-destructive/40 px-2.5 py-1 text-xs text-destructive hover:bg-destructive/10 cursor-pointer disabled:opacity-50 disabled:cursor-default"
              :disabled="!!ctx?.store.state.busy[w.id]"
              @click="stop(w.id)"
            >
              <Square class="h-3 w-3" :stroke-width="2" />
              {{ ctx?.store.state.busy[w.id] ? t('controller.conductor.stopping') : t('controller.conductor.stop') }}
            </button>
          </div>
        </li>
      </ul>

      <!-- Max workers -->
      <div
        v-if="maxWorkers !== null"
        class="flex items-center gap-2 border-t border-border/40 px-2.5 py-1.5"
      >
        <span class="flex-1 text-muted-foreground">{{ t('controller.conductor.maxWorkers') }}</span>
        <button
          class="grid h-6 w-6 place-items-center rounded-md border border-border hover:bg-accent cursor-pointer disabled:opacity-40 disabled:cursor-default"
          :aria-label="t('controller.conductor.fewer')"
          :disabled="maxBusy || maxWorkers <= MIN_MAX_WORKERS"
          @click="stepMax(-1)"
        >
          <Minus class="h-3 w-3" :stroke-width="2" />
        </button>
        <span class="w-6 text-center font-medium tabular-nums">{{ maxWorkers }}</span>
        <button
          class="grid h-6 w-6 place-items-center rounded-md border border-border hover:bg-accent cursor-pointer disabled:opacity-40 disabled:cursor-default"
          :aria-label="t('controller.conductor.more')"
          :disabled="maxBusy || maxWorkers >= MAX_MAX_WORKERS"
          @click="stepMax(1)"
        >
          <Plus class="h-3 w-3" :stroke-width="2" />
        </button>
      </div>

      <p v-if="error" class="border-t border-border/40 px-2.5 py-1 text-2xs text-destructive">
        {{ t('controller.conductor.actionFailed', { reason: error }) }}
      </p>
    </template>
  </section>
</template>
