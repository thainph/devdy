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
 * the Inbox tab (every prompt, answerable in place); here a row only says so.
 * Each row has its status glyph (shape and colour) with a short label when it
 * is not idle (running, awaiting approval, failed, stopped), the unread dot and
 * a pin. Search narrows the project's runs; a new session starts from the
 * header's "+".
 *
 * Backend-agnostic like the other controller views: state in via props, intent
 * out via events. The project lives in the PARENT so it survives opening a run
 * and coming back.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight, CircleAlert, CircleCheck, CircleSlash, CircleX, GitBranch, Loader2, Pin, PowerOff } from 'lucide-vue-next'
import RunActionSheet from './RunActionSheet.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import type { ConnStatus } from '../connection'
import type { RunInfo } from '../protocol'
import { exceedsTapSlop } from '@/lib/controllerRunBrowser'
import { isRunRunning } from '@/lib/controllerRunFilter'
import { isUnread } from '@/lib/remoteInbox'
import { listedRunTitle } from '@/lib/remoteDashboard'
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
  /** The Host keeps runs' read state: the unread dot. */
  hasSeenState?: boolean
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

/** No run list yet (still connecting): the spinner. */
const firstLoad = computed(() => !props.runs.length && props.status !== 'connected' && props.status !== 'reconnecting')
const emptyText = computed(() => {
  if (searching.value) return t('controller.browser.noResults')
  if (!props.runs.length && props.status === 'reconnecting') return t('controller.browser.disconnectedRetrying')
  return t('controller.projects.noSessions')
})

/** The project's runs in the Host's (the desktop's) order, narrowed by the search. */
const visibleRuns = computed(() => {
  const own = props.runs.filter((r) => r.project_id === props.projectId)
  if (!searching.value) return own
  const q = query.value.trim().toLowerCase()
  return own.filter((r) => runTitle(r).toLowerCase().includes(q) || r.id.toLowerCase().includes(q))
})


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

type StatusKind = 'running' | 'awaiting' | 'failed' | 'cancelled' | 'interrupted' | 'idle'

/** Coarse status of a row: drives its glyph (shape, not just colour) and label. */
function statusKind(run: RunInfo): StatusKind {
  if (pending.value.has(run.id)) return 'awaiting'
  if (isRunRunning(run)) return 'running'
  if (run.status === 'cancelled') return 'cancelled'
  if (run.status === 'interrupted') return 'interrupted'
  if (FAILED_STATUSES.has(run.status)) return 'failed'
  return 'idle'
}
const STATUS = {
  running: { icon: Loader2, tone: 'text-primary motion-safe:animate-spin' },
  awaiting: { icon: CircleAlert, tone: 'text-warning' },
  failed: { icon: CircleX, tone: 'text-destructive' },
  cancelled: { icon: CircleSlash, tone: 'text-muted-foreground' },
  interrupted: { icon: PowerOff, tone: 'text-warning' },
  idle: { icon: CircleCheck, tone: 'text-subtle-foreground' },
} as const
const LABEL_TONE: Record<StatusKind, string> = {
  running: 'text-primary',
  awaiting: 'text-warning',
  failed: 'text-destructive',
  cancelled: 'text-muted-foreground',
  interrupted: 'text-warning',
  idle: '',
}

</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <SearchField
      v-model="query"
      :placeholder="t('controller.browser.searchPlaceholder')"
      :clear-label="t('controller.browser.clearSearch')"
    />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-6">
      <ListState :loading="firstLoad" :empty="!visibleRuns.length" :empty-text="emptyText">
        <div class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/60">
          <button
            v-for="run in visibleRuns"
            :key="run.id"
            class="w-full flex items-center gap-2.5 px-3 py-2.5 text-left hover:bg-accent/50 active:bg-accent transition-colors cursor-pointer select-none"
            :title="t('controller.browser.openRun')"
            @click="onRowClick(run)"
            @touchstart.passive="onTouchStart(run, $event)"
            @touchmove.passive="onTouchMove"
            @touchend.passive="cancelLongPress"
            @touchcancel.passive="cancelLongPress"
          >
            <component
              :is="STATUS[statusKind(run)].icon"
              class="shrink-0 h-4.5 w-4.5"
              :class="STATUS[statusKind(run)].tone"
              :stroke-width="2"
              :aria-label="statusKind(run) === 'idle' ? t('controller.projects.runStatus.idle') : undefined"
              :aria-hidden="statusKind(run) === 'idle' ? undefined : 'true'"
            />
            <span class="min-w-0 flex-1">
              <span class="block text-sm font-medium truncate">{{ runTitle(run) }}</span>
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
              v-if="statusKind(run) !== 'idle'"
              class="shrink-0 text-2xs font-semibold"
              :class="LABEL_TONE[statusKind(run)]"
              data-run-status
            >{{ t(`controller.projects.runStatus.${statusKind(run)}`) }}</span>
            <span
              v-if="attentionRunIds?.has(run.id) && statusKind(run) !== 'awaiting'"
              class="shrink-0 h-2 w-2 rounded-full bg-warning"
            />
            <span
              v-if="isUnread(run, !!hasSeenState)"
              class="shrink-0 h-2 w-2 rounded-full bg-primary"
              role="img"
              :aria-label="t('controller.projects.unread')"
              data-unread
            />
            <Pin
              v-if="run.pinned"
              class="shrink-0 h-3.5 w-3.5 text-subtle-foreground"
              :stroke-width="2"
              :aria-label="t('controller.browser.pinned')"
            />
            <ChevronRight class="shrink-0 h-4 w-4 text-subtle-foreground" :stroke-width="2" />
          </button>
        </div>
      </ListState>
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
