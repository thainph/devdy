<script setup lang="ts">
/**
 * The web desktop layout's Background Processes pane.
 * Auto-refreshes every 3 s while visible. Kill/cleanup use the existing
 * confirms; Force kill needs a Host with `process_force`. The filter lives in
 * the URL (`?filter=`, `&from=dashboard` adds the way back), as on the
 * desktop. No focusSessionWindow (opens the session in its project tab instead).
 * System CPU/RAM totals consumed if present in the frame (G8 — added by T3).
 */
import { computed, onMounted, onUnmounted, reactive, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight, CircleStop, Cpu, RefreshCw, Search, Trash2 } from 'lucide-vue-next'
import { Banner, Button, Input, PageHeader, PageHeaderButton, SegmentedControl, type SegmentedOption } from '@/components/ui'
import ProcessEntryRow from '@/components/processes/ProcessEntryRow.vue'
import ProcessSummary from '@/components/processes/ProcessSummary.vue'
import { PROC_GRID } from '@/components/processes/grid'
import '@/components/dashboard/runtime.css'
import { useConfirm } from '@/composables/useConfirm'
import { useSearchBox } from '@/composables/useFindShortcut'
import { useToast } from '@/composables/useToast'
import {
  groupProcessCounts,
  parseProcFilter,
  procSections,
  strayIds,
  type ProcFilter,
  type ProcSort,
} from '@/lib/backgroundProcesses'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { remoteEntryToBg, procErrorKind } from '@/lib/remoteProcs'
import { FEATURE_PROCESS_FORCE, hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import { createProcessesSource } from '../sources/processes'
import type { PaneEmits, PaneProps } from '../panes'

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const { confirm } = useConfirm()
const { toast } = useToast()

const source = createProcessesSource()
const session = useControllerSession()
/** The Host stops single pids and cleans up leftovers (`processes_v2`), as on the phone. */
const canManage = source.canManage
/** The Host force-kills an entry (`process_force`), as the desktop's Force kill. */
const canForce = computed(() => hostHas(session.hostFeatures.value, FEATURE_PROCESS_FORCE))

const searchBox = ref<HTMLElement | null>(null)
useSearchBox(searchBox)

// Map wire entries to BgEntry for existing UI components.
const bgEntries = computed(() => source.entries.value.map(remoteEntryToBg))
const strays = computed(() => strayIds(bgEntries.value))
const counts = computed(() => groupProcessCounts(bgEntries.value))
const totalCpuVal = computed(() => bgEntries.value.reduce((n, e) => n + e.cpu, 0))
const totalRssVal = computed(() => bgEntries.value.reduce((n, e) => n + e.rss_kb, 0))
const leftoverRss = computed(() => bgEntries.value.filter((e) => e.state !== 'active').reduce((n, e) => n + e.rss_kb, 0))
const cpuMax = computed(() => Math.max(0, ...bgEntries.value.map((e) => e.cpu)))
const rssMax = computed(() => Math.max(0, ...bgEntries.value.map((e) => e.rss_kb)))


// ── Filter (kept in the URL so the Dashboard can deep-link), search, sort ──
const pageParams = computed(() => (props.surface.kind === 'page' ? (props.surface.params ?? {}) : {}))
const filter = computed<ProcFilter>({
  get: () => parseProcFilter(pageParams.value.filter),
  set: (v) => {
    const next = { ...pageParams.value }
    if (v === 'all') delete next.filter
    else next.filter = v
    emit('set-params', next)
  },
})
const fromDashboard = computed(() => pageParams.value.from === 'dashboard')
const filterOptions = computed<SegmentedOption<ProcFilter>[]>(() =>
  (['all', 'leftovers', 'sessions', 'services'] as const).map((f) => ({
    value: f,
    label: `${t(`processes.filter.${f}`)} ${counts.value[f]}`,
  })),
)

const query = ref('')
const sort = ref<ProcSort>('rss')
const sections = computed(() => procSections(bgEntries.value, filter.value, query.value, sort.value))

const SECTION_META = computed(() => ({
  leftovers: { title: t('processes.sections.leftovers'), hint: t('processes.sections.leftoversHint'), dot: 'bg-warning' },
  sessions: { title: t('processes.sections.sessions'), hint: '', dot: 'bg-primary' },
  services: { title: t('processes.sections.services'), hint: t('processes.sections.servicesHint'), dot: 'bg-muted-foreground' },
}))

const COLUMNS = computed(() => [
  { label: t('processes.col.name'), sort: null, right: false },
  { label: t('processes.col.kind'), sort: null, right: false },
  { label: t('processes.col.state'), sort: null, right: false },
  { label: t('processes.col.procs'), sort: 'procs' as const, right: true },
  { label: t('processes.col.cpu'), sort: 'cpu' as const, right: true },
  { label: t('processes.col.ram'), sort: 'rss' as const, right: true },
  { label: t('processes.col.age'), sort: 'age' as const, right: true },
  { label: '', sort: null, right: true },
])

const now = ref(Date.now())
watch(() => source.entries.value, () => { now.value = Date.now() })

const busy = reactive(new Set<string>())
const bulkBusy = ref(false)

// Auto-refresh every 3 s while the pane is mounted and the document is visible.
// Pauses when the user switches tabs / minimises the window (document.hidden),
// resumes immediately on return. Runs regardless of which pane has focus so
// that the data stays fresh in split views too.
let refreshTimer: ReturnType<typeof setInterval> | null = null

function startAutoRefresh() {
  if (refreshTimer || document.hidden) return
  source.refresh()
  refreshTimer = setInterval(() => { if (!document.hidden) source.refresh() }, 3000)
}
function stopAutoRefresh() {
  if (refreshTimer) { clearInterval(refreshTimer); refreshTimer = null }
}

function onVisibilityChange() {
  if (document.hidden) stopAutoRefresh()
  else startAutoRefresh()
}

onMounted(() => {
  document.addEventListener('visibilitychange', onVisibilityChange)
  startAutoRefresh()
})
onUnmounted(() => {
  document.removeEventListener('visibilitychange', onVisibilityChange)
  stopAutoRefresh()
})

function reportStopped(n: number) {
  if (n > 0) toast.success(t('processes.toast.stopped', { n }, n))
  else toast.info(t('processes.toast.nothingStopped'))
}

async function runKill(ids: string[], force: boolean) {
  ids.forEach((id) => busy.add(id))
  let stopped = 0
  for (const id of ids) {
    try {
      await source.killEntry(id, force)
      stopped++
    } catch (e) {
      const kind = procErrorKind((e as Error).message)
      if (kind !== 'gone') toast.error(t('processes.toast.failed', { error: String(e) }))
      else stopped++
    }
  }
  ids.forEach((id) => busy.delete(id))
  reportStopped(stopped)
}

async function stopEntry(e: ReturnType<typeof remoteEntryToBg>) {
  if (e.state === 'active' && e.kind === 'run') {
    const ok = await confirm({
      title: t('processes.confirm.stopSessionTitle'),
      message: t('processes.confirm.stopSessionMessage', { label: e.label }),
      confirmLabel: t('processes.actions.stop'),
    })
    if (!ok) return
  }
  await runKill([e.id], false)
}

async function forceEntry(e: ReturnType<typeof remoteEntryToBg>) {
  const ok = await confirm({
    title: t('processes.confirm.forceTitle'),
    message: t('processes.confirm.forceMessage', { label: e.label }),
    confirmLabel: t('processes.actions.forceKill'),
  })
  if (ok) await runKill([e.id], true)
}


async function killPid(e: ReturnType<typeof remoteEntryToBg>, pid: number) {
  busy.add(e.id)
  try {
    await source.killPid(pid)
  } catch (err) {
    toast.error(t('processes.toast.failed', { error: String(err) }))
  } finally {
    busy.delete(e.id)
  }
}

async function stopLeftovers() {
  const n = counts.value.leftovers
  const ok = await confirm({
    title: t('processes.confirm.stopLeftoversTitle'),
    message: t('processes.confirm.stopLeftoversMessage', { n }, n),
    confirmLabel: t('processes.stopAllLeftovers'),
  })
  if (!ok) return
  bulkBusy.value = true
  try {
    await source.cleanupLeftovers(strays.value)
    source.refresh()
  } catch (e) {
    toast.error(t('processes.toast.failed', { error: String(e) }))
  } finally {
    bulkBusy.value = false
  }
}

async function stopEverything() {
  const ok = await confirm({
    title: t('processes.confirm.stopAllTitle'),
    message: t('processes.confirm.stopAllMessage', { n: counts.value.all }),
    confirmLabel: t('processes.stopAll'),
  })
  if (!ok) return
  bulkBusy.value = true
  try {
    await runKill(bgEntries.value.map((e) => e.id), false)
  } finally {
    bulkBusy.value = false
  }
}

function openSession(e: ReturnType<typeof remoteEntryToBg>) {
  if (e.run_id && e.project_id) {
    emit('open-session', e.run_id, e.project_id)
  }
}
</script>

<template>
  <section
    class="@container/screen flex flex-col h-full min-h-0"
    :data-pane-key="paneKeyOf(props.surface)"
  >
    <PageHeader :title="t('processes.title')" :count="counts.all > 0 ? counts.all : null">
      <template v-if="fromDashboard" #leading>
        <button
          type="button"
          class="flex cursor-pointer items-center gap-1 rounded px-1 text-sm text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
          @click="emit('open-surface', 'dashboard')"
        >
          {{ t('processes.backToDashboard') }}
        </button>
        <ChevronRight class="h-3.5 w-3.5 text-muted-foreground" :stroke-width="2" aria-hidden="true" />
      </template>
      <template #actions>
        <Button variant="outline" size="icon" :title="t('processes.refresh')" :aria-label="t('processes.refresh')" @click="source.refresh()">
          <RefreshCw class="h-3.5 w-3.5" :stroke-width="1.75" />
        </Button>
        <PageHeaderButton
          v-if="canManage && strays.length > 0"
          variant="destructive"
          :label="t('processes.stopAllLeftovers')"
          :disabled="bulkBusy"
          @click="stopLeftovers"
        >
          <Trash2 class="h-3.5 w-3.5" :stroke-width="1.75" />
        </PageHeaderButton>
        <PageHeaderButton v-if="bgEntries.length > 0" :label="t('processes.stopAll')" :disabled="bulkBusy" @click="stopEverything">
          <CircleStop class="h-3.5 w-3.5" :stroke-width="1.75" />
        </PageHeaderButton>
      </template>
    </PageHeader>

    <div class="flex-1 overflow-auto p-3 @[40rem]/screen:p-6">
      <!-- Loading skeleton -->
      <div v-if="source.loading.value && bgEntries.length === 0" class="space-y-3">
        <div class="grid grid-cols-1 gap-3 @[28rem]/screen:grid-cols-2 @[64rem]/screen:grid-cols-4">
          <div v-for="i in 4" :key="i" class="h-32 rounded-lg border border-border bg-card animate-pulse" />
        </div>
        <div class="h-64 rounded-lg border border-border bg-card animate-pulse" />
      </div>

      <!-- Error -->
      <Banner v-else-if="source.error.value && bgEntries.length === 0" tone="destructive">
        {{ source.error.value }}
      </Banner>

      <!-- Empty -->
      <div v-else-if="bgEntries.length === 0" class="flex flex-col items-center justify-center h-full min-h-80 text-center">
        <div class="flex h-12 w-12 items-center justify-center rounded-xl bg-muted mb-4">
          <Cpu class="h-6 w-6 text-muted-foreground" :stroke-width="1.5" />
        </div>
        <p class="text-sm font-medium">{{ t('processes.empty.title') }}</p>
        <p class="text-xs text-muted-foreground mt-1 max-w-80">{{ t('processes.empty.hint') }}</p>
      </div>

      <div v-else class="space-y-4">
        <ProcessSummary
          :cpu="totalCpuVal"
          :cpu-history="source.cpuHistory.value"
          :rss-kb="totalRssVal"
          :rss-history="source.rssHistory.value"
          :total-mem-kb="source.totalMemKb.value"
          :cpu-count="source.cpuCount.value"
          :counts="counts"
          :group-count="bgEntries.length"
          :leftover-rss-kb="leftoverRss"
          @review="filter = 'leftovers'"
        />

        <div class="flex flex-wrap items-center gap-2">
          <SegmentedControl v-model="filter" :options="filterOptions" :stretch="false" />
          <div ref="searchBox" data-find-shortcut class="relative w-64 min-w-0 max-w-full">
            <Search class="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground" :stroke-width="1.75" />
            <Input v-model="query" type="search" size="sm" class="pl-7" :placeholder="t('processes.search')" :aria-label="t('processes.search')" />
          </div>
          <span class="ml-auto text-meta text-muted-foreground">{{ t('processes.autoRefresh') }}</span>
        </div>

        <div class="overflow-x-auto rounded-lg border border-border/70 bg-card">
          <div class="min-w-[920px]">
            <div class="grid items-center gap-3 border-b border-border/60 px-3 py-2 text-meta text-muted-foreground" :class="PROC_GRID">
              <template v-for="(c, i) in COLUMNS" :key="i">
                <button
                  v-if="c.sort"
                  type="button"
                  class="cursor-pointer text-right hover:text-foreground"
                  :class="sort === c.sort && 'font-semibold text-foreground'"
                  :title="t('processes.col.sortBy', { col: c.label })"
                  :aria-pressed="sort === c.sort"
                  @click="sort = c.sort"
                >
                  {{ c.label }}
                </button>
                <span v-else :class="[c.right && 'text-right', i === 0 && 'pl-5.5']">{{ c.label }}</span>
              </template>
            </div>

            <template v-for="s in sections" :key="s.key">
              <div class="flex items-center gap-2 border-b border-border/50 bg-muted/40 px-3 py-1.5 text-meta">
                <span class="h-2 w-2 shrink-0 rounded-full" :class="SECTION_META[s.key].dot" />
                <span class="font-semibold">{{ SECTION_META[s.key].title }}</span>
                <span class="text-muted-foreground">({{ s.items.length }})</span>
                <span v-if="SECTION_META[s.key].hint" class="ml-1 truncate text-muted-foreground">{{ SECTION_META[s.key].hint }}</span>
              </div>
              <div class="divide-y divide-border/50 border-b border-border/50 last:border-b-0">
                <ProcessEntryRow
                  v-for="e in s.items"
                  :key="e.id"
                  :entry="e"
                  :now="now"
                  :cpu-max="cpuMax"
                  :rss-max="rssMax"
                  :busy="busy.has(e.id) || bulkBusy"
                  :can-force="canForce"
                  :can-kill-pid="canManage"
                  @stop="stopEntry(e)"
                  @force="forceEntry(e)"
                  @open="openSession(e)"
                  @kill-pid="(pid) => killPid(e, pid)"
                />
              </div>
            </template>

            <p v-if="sections.length === 0" class="px-3 py-8 text-center text-xs text-muted-foreground">
              {{ query.trim() ? t('processes.noMatch', { q: query.trim() }) : t('processes.noneInFilter') }}
            </p>
          </div>
          <p class="border-t border-border/60 px-3 py-2 text-meta text-muted-foreground">{{ canForce ? t('processes.signalsHint') : t('processes.signalsHintWeb') }}</p>
        </div>
      </div>
    </div>
  </section>
</template>
