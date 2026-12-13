<script lang="ts">
// Hand choices (which sessions show their workers) last for the app session:
// kept at module level so leaving the screen and coming back keeps them.
const sessionOpen: Record<string, boolean> = {}
</script>

<script setup lang="ts">
/**
 * Shared Dashboard layout: the four stat tiles plus the running tray. Pure
 * component — no Tauri, store, composable (except allow-list) or router imports.
 * The desktop wraps it in DashboardView (HistoryList + SessionMenu); the web
 * controller wraps it in DashboardPane (simple run list).
 *
 * Slots:
 *  #history  — the right column (HistoryList on desktop, run list on web)
 *  #overlay  — floating elements (SessionMenu on desktop, nothing on web)
 */
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Activity } from 'lucide-vue-next'
import { Banner, Button, PageHeader } from '@/components/ui'
import StatSessions from './StatSessions.vue'
import StatQuota from './StatQuota.vue'
import StatResources from './StatResources.vue'
import StatToday from './StatToday.vue'
import SessionTree from './SessionTree.vue'
import TrayEmpty from './TrayEmpty.vue'
import {
  buildTree,
  displayOrder,
  filterCounts,
  layoutTree,
  parentOf,
  stepOrder,
  stepQueue,
  waitQueue,
  type QuickFilter,
  type RtSession,
} from '@/lib/runtimeDashboard'
import type { QuotaView, ResourcesView } from '@/lib/viewTypes'
import type { RuntimeToday } from '@/lib/runtimeSnapshot'

defineOptions({ name: 'DashboardLayout' })

const props = withDefaults(
  defineProps<{
    sessions: readonly RtSession[]
    now: number
    quotas: readonly QuotaView[]
    resources: ResourcesView | null
    today: RuntimeToday | null
    activity: readonly number[]
    loaded?: boolean
    loadError?: string | null
    hasSnapshot?: boolean
    snapshotStale?: boolean
    cleaning?: boolean
    /** True while a confirm dialog is open (suppress keyboard shortcuts). */
    confirmOpen?: boolean
    /** Web controller mode: suppress desktop-only snapshot hints and '/' shortcut. */
    webMode?: boolean
    /** Override the quota tile's accessible open-label (web uses sheet wording). */
    openStatsLabel?: string
    /** This pane has keyboard focus in a split view (default true = always active). */
    focused?: boolean
  }>(),
  { loaded: false, loadError: null, hasSnapshot: false, snapshotStale: false, cleaning: false, confirmOpen: false, webMode: false, focused: true },
)

const emit = defineEmits<{
  'open-session': [runId: string, projectId?: string]
  /** Right-click menu on a running row (desktop only). */
  'menu': [id: string, event: MouseEvent]
  'open-processes': [filter?: 'leftovers']
  'clean-up': []
  'open-stats': []
  /** Layout wants the history panel's search field to focus (desktop: '/' key). */
  'focus-search': []
}>()

const { t, locale } = useI18n()

// ── Filter / tree ────────────────────────────────────────────────────────────
const filter = ref<QuickFilter | null>(null)
const openMap = ref<Record<string, boolean>>({ ...sessionOpen })
watch(openMap, (m) => Object.assign(sessionOpen, m), { deep: true })

const total = computed(() => props.sessions.length)
const nodes = computed(() => buildTree(props.sessions))
const rows = computed(() => layoutTree(nodes.value, { query: '', filter: filter.value, open: openMap.value }))
const order = computed(() => displayOrder(rows.value))
const queue = computed(() => waitQueue(props.sessions))
const counts = computed(() => filterCounts(props.sessions))
const parents = computed(() => nodes.value.filter((n) => n.children.length).map((n) => n.session.id))

function toggleWorkers(id: string) {
  const r = rows.value.find((x) => x.session.id === id)
  openMap.value = { ...openMap.value, [id]: !(r?.open ?? false) }
}
function setAllOpen(on: boolean) {
  openMap.value = { ...openMap.value, ...Object.fromEntries(parents.value.map((id) => [id, on])) }
}
function toggleFilter(f: QuickFilter) {
  filter.value = filter.value === f ? null : f
}
watch(counts, (c) => {
  if (filter.value && !c[filter.value]) filter.value = null
})

// ── Selection (keyboard) ────────────────────────────────────────────────────
const selectedId = ref<string | null>(null)
const selected = computed<RtSession | null>(() => props.sessions.find((s) => s.id === selectedId.value) ?? null)

function select(id: string | null) {
  if (!id) return
  selectedId.value = id
  const parent = parentOf(nodes.value, id)
  if (parent && !rows.value.find((r) => r.session.id === parent)?.open) {
    openMap.value = { ...openMap.value, [parent]: true }
  }
  void nextTick(() => {
    const el = document.querySelector<HTMLElement>(`[data-session-id="${CSS.escape(id)}"]`)
    const reduce = window.matchMedia?.('(prefers-reduced-motion: reduce)').matches
    el?.scrollIntoView({ block: 'nearest', behavior: reduce ? 'auto' : 'smooth' })
  })
}

function openById(id: string) {
  selectedId.value = id
  const s = props.sessions.find((x) => x.id === id)
  if (s) emit('open-session', s.runId, s.projectId)
}

function openSelected() {
  if (!selected.value) return
  emit('open-session', selected.value.runId, selected.value.projectId)
}

// ── Keyboard ─────────────────────────────────────────────────────────────────
function typingIn(el: EventTarget | null): boolean {
  if (!(el instanceof HTMLElement)) return false
  return el.isContentEditable || ['INPUT', 'TEXTAREA', 'SELECT'].includes(el.tagName)
}

function onKey(e: KeyboardEvent) {
  if (!props.focused) return
  if (e.defaultPrevented || e.metaKey || e.ctrlKey || e.altKey || e.isComposing) return
  if (e.repeat || props.confirmOpen || typingIn(e.target)) return
  switch (e.key) {
    case '/':
      e.preventDefault()
      emit('focus-search')
      break
    case 'j':
      select(stepOrder(order.value, selectedId.value, 1))
      break
    case 'k':
      select(stepOrder(order.value, selectedId.value, -1))
      break
    case 'n':
      select(stepQueue(queue.value, selectedId.value, 1))
      break
    case 'Enter':
      if (e.target instanceof HTMLElement && ['BUTTON', 'A'].includes(e.target.tagName)) return
      openSelected()
      break
  }
}
onMounted(() => window.addEventListener('keydown', onKey))
onBeforeUnmount(() => window.removeEventListener('keydown', onKey))

// ── Today date label ─────────────────────────────────────────────────────────
const todayLabel = computed(() =>
  new Date(props.now).toLocaleDateString(locale.value, { weekday: 'long', day: '2-digit', month: '2-digit' }),
)

const ALL_SHORTCUTS = [
  { keys: ['/'], label: 'search', webHide: true },
  { keys: ['j', 'k'], label: 'pick', webHide: false },
  { keys: ['n'], label: 'next', webHide: false },
  { keys: ['Enter'], label: 'open', webHide: false },
] as const
const SHORTCUTS = computed(() => ALL_SHORTCUTS.filter((s) => !props.webMode || !s.webHide))
</script>

<template>
  <div class="@container/screen flex h-full flex-col">
    <PageHeader :title="t('dashboard.title')">
      <template #leading>
        <Activity class="h-4 w-4 shrink-0 text-primary" :stroke-width="2" />
      </template>
      <template #meta>
        <span class="hidden min-w-0 truncate text-meta text-muted-foreground @[40rem]/page-header:inline">{{ t('dashboard.subtitle', { date: todayLabel }) }}</span>
      </template>
      <template #actions>
        <slot name="header-actions" />
        <span v-if="SHORTCUTS.length" class="hidden flex-wrap items-center gap-1.5 text-2xs text-muted-foreground @[56rem]/page-header:flex" :aria-label="t('dashboard.shortcuts.label')">
          <template v-for="(k, i) in SHORTCUTS" :key="k.label">
            <span v-if="i" aria-hidden="true">·</span>
            <kbd v-for="key in k.keys" :key="key" class="rt-kbd rounded border border-b-2 border-border bg-card px-1 font-mono text-2xs text-foreground">{{ key }}</kbd>
            <span>{{ t(`dashboard.shortcuts.${k.label}`) }}</span>
          </template>
        </span>
      </template>
    </PageHeader>

    <div class="min-h-0 flex-1 overflow-y-auto px-3 py-3 @[40rem]/screen:px-6 @[40rem]/screen:py-4">
      <div class="@container flex flex-col gap-3.5">
        <Banner v-if="loadError" tone="destructive">{{ t('dashboard.loadError', { error: loadError }) }}</Banner>
        <p v-else-if="!webMode && loaded && !hasSnapshot" class="text-meta text-muted-foreground">{{ t('dashboard.fallbackHint') }}</p>
        <p v-else-if="!webMode && snapshotStale" class="text-meta text-warning">{{ t('dashboard.staleHint') }}</p>

        <div class="grid grid-cols-1 gap-2.5 @min-[540px]:grid-cols-2 @min-[1180px]:grid-cols-[1.5fr_0.9fr_1fr_1.4fr]">
          <StatSessions :total="total" :counts="counts" :filter="filter" :activity="(activity as number[])" @filter="toggleFilter" />
          <StatQuota :quotas="(quotas as QuotaView[])" :now="now" :open-title="openStatsLabel" @open="emit('open-stats')" />
          <StatResources :resources="resources" :busy="cleaning" @clean="emit('clean-up')" @open="(f) => emit('open-processes', f)" />
          <StatToday :today="today" :now="now" />
        </div>

        <div class="grid grid-cols-1 items-stretch gap-4 @min-[1000px]:grid-cols-[minmax(0,1.55fr)_minmax(320px,1fr)]">
          <section class="rt-tray flex min-w-0 flex-col gap-1.5 p-1.5" :aria-label="t('dashboard.running.title')">
            <div class="flex min-h-7 flex-wrap items-center gap-2 pt-1 pr-1 pb-0.5 pl-2">
              <span class="grid h-6 w-6 shrink-0 place-items-center rounded-md bg-success/15 text-success" aria-hidden="true">
                <Activity class="h-3.5 w-3.5" :stroke-width="2" />
              </span>
              <h2 class="text-body font-bold">{{ t('dashboard.running.title') }}</h2>
              <span class="rounded-full bg-muted px-2 text-meta font-bold text-muted-foreground tabular-nums">{{ total }}</span>
              <span class="ml-auto flex gap-1.5">
                <Button variant="outline" size="xs" :disabled="!parents.length" @click="setAllOpen(true)">{{ t('dashboard.toolbar.expandAll') }}</Button>
                <Button variant="outline" size="xs" :disabled="!parents.length" @click="setAllOpen(false)">{{ t('dashboard.toolbar.collapseAll') }}</Button>
              </span>
            </div>

            <div class="flex min-h-[240px] flex-1 flex-col">
              <TrayEmpty v-if="loaded && !total" :title="t('dashboard.emptyTitle')" :hint="t('dashboard.empty')" />
              <TrayEmpty v-else-if="filter !== null && !rows.length" :title="t('dashboard.noMatch')" />

              <SessionTree
                v-if="rows.length"
                :rows="rows"
                :selected-id="selectedId"
                :now="now"
                @toggle="toggleWorkers"
                @select="openById"
                @menu="(id, e) => { select(id); emit('menu', id, e) }"
              />
            </div>
          </section>

          <slot name="history" />
        </div>
      </div>
    </div>

    <slot name="overlay" />
  </div>
</template>
