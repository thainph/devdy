<script setup lang="ts">
/**
 * One project's sessions (Project tab → a card's Sessions).
 *
 * A paired device may drive every run on the Host (SRS BR-005 v1.1: the trust
 * boundary is device approval, not per-run share); the Project tab lists the
 * projects, and this screen the runs of the one picked there.
 *
 * Order is the desktop's, exactly: the Host sends runs pinned-first, then by
 * last activity, and nothing here re-sorts. Runs awaiting a decision live in
 * the Inbox tab (every prompt, answerable in place); here they only keep a
 * badge. Search and the filter chips narrow the project's runs; a new session
 * starts from the header's "+".
 *
 * Backend-agnostic like the other controller views: state in via props, intent
 * out via events. The project lives in the PARENT so it survives opening a run
 * and coming back.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { AlertTriangle, ChevronRight, GitBranch, Pin } from 'lucide-vue-next'
import RunActionSheet from './RunActionSheet.vue'
import SearchField from './SearchField.vue'
import type { ConnStatus } from '../connection'
import type { RunInfo } from '../protocol'
import { exceedsTapSlop } from '@/lib/controllerRunBrowser'
import { filterRuns, filterCounts, isRunRunning, type RunFilter } from '@/lib/controllerRunFilter'
import { listedRunTitle } from '@/lib/remoteDashboard'
import { runStatusIcon } from '@/lib/runDisplay'
import { relativeAge } from '@/lib/itemText'

const props = defineProps<{
  status: ConnStatus
  runs: RunInfo[]
  /** Run ids awaiting a permission decision. */
  pendingRunIds: string[]
  /** Run ids with active liveness attention notices. */
  attentionRunIds?: Set<string>
  /** The project whose runs show. Owned by the parent. */
  projectId: string
  /** Whether the Host has negotiated FEATURE_RUN_ACTIONS. */
  hasRunActions?: boolean
}>()

const emit = defineEmits<{
  open: [runId: string]
  'run-rename': [runId: string, title: string]
  'run-toggle-pin': [runId: string]
  'run-mark-unread': [runId: string]
  'run-rerun': [runId: string]
  'run-delete': [runId: string]
}>()

const { t } = useI18n()

const pending = computed(() => new Set(props.pendingRunIds))

const query = ref('')
const searching = computed(() => query.value.trim().length > 0)

function runTitle(run: RunInfo): string {
  return listedRunTitle(run) ?? t('controller.browser.untitled', { id: run.id.slice(0, 8) })
}

/** The project's runs, narrowed by the search. */
const visibleRuns = computed(() => {
  const own = props.runs.filter((r) => r.project_id === props.projectId)
  if (!searching.value) return own
  const q = query.value.trim().toLowerCase()
  return own.filter((r) => runTitle(r).toLowerCase().includes(q) || r.id.toLowerCase().includes(q))
})

const activeFilter = ref<RunFilter>('all')
const filteredRuns = computed(() => filterRuns(visibleRuns.value, activeFilter.value, pending.value))
const counts = computed(() => filterCounts(visibleRuns.value, pending.value))

// Long-press to open the action sheet. A row opens only from its click (one
// tap = one open; a scroll never clicks); touches just arm the long-press.
const sheetRun = ref<RunInfo | null>(null)
let longPressTimer: ReturnType<typeof setTimeout> | null = null
let touchStart: { x: number; y: number } | null = null
// The long-press opened the sheet: swallow the click its release may fire.
let suppressClick = false

function onTouchStart(run: RunInfo, e: TouchEvent) {
  cancelLongPress()
  suppressClick = false
  const touch = e.touches[0]
  touchStart = touch ? { x: touch.clientX, y: touch.clientY } : null
  longPressTimer = setTimeout(() => {
    longPressTimer = null
    suppressClick = true
    sheetRun.value = run
  }, 500)
}

function onTouchMove(e: TouchEvent) {
  const touch = e.touches[0]
  if (!touchStart || !touch) return
  if (exceedsTapSlop(touchStart, { x: touch.clientX, y: touch.clientY })) cancelLongPress()
}

function cancelLongPress() {
  if (longPressTimer !== null) {
    clearTimeout(longPressTimer)
    longPressTimer = null
  }
}

function onRowClick(run: RunInfo) {
  if (suppressClick) {
    suppressClick = false
    return
  }
  emit('open', run.id)
}

const FAILED_STATUSES = new Set(['failed', 'error', 'cancelled'])

/** Coarse status of a row: drives its glyph (shape, not just colour) and spoken label. */
function statusKind(run: RunInfo): 'running' | 'failed' | 'cancelled' | 'idle' {
  if (isRunRunning(run)) return 'running'
  if (run.status === 'cancelled') return 'cancelled'
  if (FAILED_STATUSES.has(run.status)) return 'failed'
  return 'idle'
}
const STATUS_TONE = {
  running: 'text-success animate-pulse',
  failed: 'text-destructive',
  cancelled: 'text-destructive',
  idle: 'text-subtle-foreground',
} as const

</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <SearchField
      v-model="query"
      :placeholder="t('controller.browser.searchPlaceholder')"
      :clear-label="t('controller.browser.clearSearch')"
    />

    <div class="flex gap-1.5 overflow-x-auto px-3 py-2 scrollbar-none shrink-0">
      <button
        v-for="f in (['all', 'running', 'awaiting', 'failed', 'pinned'] as RunFilter[])"
        :key="f"
        class="shrink-0 rounded-full border px-3 py-1 text-xs font-medium transition-colors"
        :class="activeFilter === f
          ? 'border-primary bg-primary text-primary-foreground'
          : 'border-border bg-background text-foreground active:bg-muted/60'"
        @click="activeFilter = f"
      >
        {{ f === 'all'
          ? t('controller.browser.filter.all')
          : t(`controller.browser.filter.${f}`, { count: counts[f] }) }}
      </button>
    </div>

    <main class="flex-1 min-h-0 overflow-auto">
      <p v-if="!filteredRuns.length" class="px-3 py-8 text-center text-sm text-subtle-foreground">
        <template v-if="searching">{{ t('controller.browser.noResults') }}</template>
        <template v-else-if="status === 'connected' || runs.length">{{ t('controller.projects.noSessions') }}</template>
        <template v-else-if="status === 'reconnecting'">{{ t('controller.browser.disconnectedRetrying') }}</template>
        <template v-else>{{ t('controller.browser.loading') }}</template>
      </p>
      <button
        v-for="run in filteredRuns"
        :key="run.id"
        class="w-full flex items-center gap-2.5 px-3 py-2.5 text-left border-b border-border/40 active:bg-accent transition-colors cursor-pointer select-none"
        :title="t('controller.browser.openRun')"
        @click="onRowClick(run)"
        @touchstart.passive="onTouchStart(run, $event)"
        @touchmove.passive="onTouchMove"
        @touchend.passive="cancelLongPress"
        @touchcancel.passive="cancelLongPress"
      >
        <component
          :is="runStatusIcon(statusKind(run) === 'idle' ? '' : statusKind(run))"
          class="shrink-0 h-3 w-3"
          :class="STATUS_TONE[statusKind(run)]"
          :stroke-width="2.25"
          aria-hidden="true"
        />
        <span class="sr-only">{{ t(`controller.browser.status.${statusKind(run)}`) }}</span>
        <span class="min-w-0 flex-1">
          <span class="block text-sm truncate">{{ runTitle(run) }}</span>
          <span class="flex items-center gap-1 text-2xs text-subtle-foreground truncate">
            <span>{{ run.engine || run.type }}</span>
            <template v-if="run.worktree_branch">
              <span>·</span>
              <GitBranch class="h-2.5 w-2.5 shrink-0" :stroke-width="2" />
              <span class="truncate">{{ run.worktree_branch }}</span>
            </template>
            <template v-if="run.updated_at">
              <span>·</span>
              <span>{{ relativeAge(run.updated_at) }}</span>
            </template>
          </span>
        </span>
        <span
          v-if="pending.has(run.id)"
          class="shrink-0 inline-flex items-center gap-1 rounded-md bg-warning/15 px-1.5 py-0.5 text-2xs font-medium text-warning"
          :title="t('controller.browser.needsApproval')"
        >
          <AlertTriangle class="h-3 w-3" :stroke-width="2" />
        </span>
        <span
          v-else-if="attentionRunIds?.has(run.id)"
          class="shrink-0 h-2 w-2 rounded-full bg-warning"
        />
        <Pin
          v-if="run.pinned"
          class="shrink-0 h-3.5 w-3.5 text-subtle-foreground"
          :stroke-width="2"
          :aria-label="t('controller.browser.pinned')"
        />
        <ChevronRight class="shrink-0 h-4 w-4 text-subtle-foreground" :stroke-width="2" />
      </button>
    </main>

    <!-- Run action sheet (long-press from the run list) -->
    <RunActionSheet
      :run="sheetRun"
      :has-run-actions="!!hasRunActions"
      @close="sheetRun = null"
      @rename="(title) => { emit('run-rename', sheetRun!.id, title); sheetRun = null }"
      @toggle-pin="() => { emit('run-toggle-pin', sheetRun!.id); sheetRun = null }"
      @mark-unread="() => { emit('run-mark-unread', sheetRun!.id); sheetRun = null }"
      @rerun="() => { emit('run-rerun', sheetRun!.id); sheetRun = null }"
      @delete="() => { emit('run-delete', sheetRun!.id); sheetRun = null }"
    />
  </div>
</template>
