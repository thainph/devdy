<script setup lang="ts">
/**
 * C5 — Background Processes (enhanced).
 * A 3-way filter tab (active / leftover / orphan) under the tab header, then a
 * summary card (CPU + RAM totals with sparklines and stray warning), sortable
 * entries in one card with expandable child-process trees, and per-entry /
 * per-pid stop actions. Refresh sits in the tab header (App).
 *
 * Backend-agnostic: state comes in as props, actions go out as events.
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronDown, ChevronUp, Loader2, X } from 'lucide-vue-next'
import type { RemoteProcEntry } from '../protocol'
import { Button } from '@/components/ui'
import type { ConnStatus } from '../connection'
import ControllerSheet from './ControllerSheet.vue'
import CountFilter, { type CountFilterOption } from './CountFilter.vue'
import ListState from './ListState.vue'
import { useStoredChoice } from '../composables/useStoredChoice'
import { formatRss, formatCpu, filterEntries, sortByRss, sortByCpu, strayIds, strayRss, tabCounts, totalCpu, totalRss } from '@/lib/remoteProcs'
import type { ProcFilter } from '@/lib/remoteProcs'

const props = defineProps<{
  status: ConnStatus
  entries: RemoteProcEntry[]
  cpuHistory: number[]
  rssHistory: number[]
  /** Set of entry ids currently being stopped. */
  killing: Set<string>
  /** Set of pids currently being stopped individually. */
  killingPids: Set<number>
  /** Last kill error message, or null. */
  killError: string | null
  /** True while cleanup_leftovers is in-flight. */
  cleaningUp: boolean
  /** The Host stops single pids and cleans up leftovers (`processes_v2`). */
  canManage: boolean
}>()

const emit = defineEmits<{
  kill: [id: string]
  'kill-pid': [pid: number]
  cleanup: [ids: string[]]
  'open-session': [runId: string]
  'clear-error': []
}>()

const { t } = useI18n()

// ---- filter + sort ----
const PROC_FILTERS: readonly ProcFilter[] = ['active', 'leftover', 'orphan']
const filter = useStoredChoice<ProcFilter>('devdy.controller.processesFilter', PROC_FILTERS, 'active')
const sort = ref<'rss' | 'cpu'>('rss')

const filterOptions = computed<CountFilterOption<ProcFilter>[]>(() => {
  const counts = tabCounts(props.entries)
  return PROC_FILTERS.map((value) => ({
    value,
    label: t(`controllerC3C5.processes.filter.${value}`),
    count: counts[value],
    // Leftovers and orphans want cleaning up: amber while there are any.
    tone: value === 'active' ? undefined : 'warning',
  }))
})

const visibleEntries = computed(() => {
  const filtered = filterEntries(props.entries, filter.value)
  return sort.value === 'cpu' ? sortByCpu(filtered) : sortByRss(filtered)
})

// ---- summary totals ----
const totalCpuVal = computed(() => totalCpu(props.entries))
const totalRssVal = computed(() => totalRss(props.entries))
const strays = computed(() => strayIds(props.entries))
const strayRssVal = computed(() => strayRss(props.entries))

// ---- sparklines (simple SVG polyline from history arrays) ----
function sparklinePath(values: number[], width = 60, height = 20): string {
  if (values.length < 2) return ''
  const max = Math.max(...values, 1)
  const pts = values.map((v, i) => {
    const x = (i / (values.length - 1)) * width
    const y = height - (v / max) * height
    return `${x.toFixed(1)},${y.toFixed(1)}`
  })
  return pts.join(' ')
}

// ---- expand/collapse ----
const expanded = ref<Set<string>>(new Set())

function toggleExpand(id: string): void {
  if (expanded.value.has(id)) expanded.value.delete(id)
  else expanded.value.add(id)
  // Trigger reactivity (Set is not deeply reactive by default).
  expanded.value = new Set(expanded.value)
}

// ---- per-entry kill confirm ----
const confirmKillId = ref<string | null>(null)

function openKillConfirm(id: string): void {
  confirmKillId.value = id
}
function closeKillConfirm(): void {
  confirmKillId.value = null
}
function confirmKill(): void {
  const id = confirmKillId.value
  if (!id) return
  confirmKillId.value = null
  emit('kill', id)
}

// ---- cleanup confirm: stops exactly the strays listed when it opened ----
const confirmCleanupIds = ref<string[] | null>(null)

function confirmCleanup(): void {
  const ids = confirmCleanupIds.value
  confirmCleanupIds.value = null
  if (ids && ids.length > 0) emit('cleanup', ids)
}

// ---- per-pid kill confirm (tap-twice style: first tap arms, second fires) ----
const armedPid = ref<number | null>(null)

function handleKillPid(pid: number): void {
  if (armedPid.value === pid) {
    armedPid.value = null
    emit('kill-pid', pid)
  } else {
    armedPid.value = pid
    // Auto-disarm after 3 seconds if not tapped again.
    setTimeout(() => {
      if (armedPid.value === pid) armedPid.value = null
    }, 3000)
  }
}

function uptimeLabel(secs: number): string {
  if (secs < 60) return '<1m'
  const m = Math.floor(secs / 60)
  const h = Math.floor(m / 60)
  if (h > 0) return `${h}h${m % 60 > 0 ? `${m % 60}m` : ''}`
  return `${m}m`
}

const loading = ref(props.entries.length === 0 && props.status !== 'connected')
/** Before the first list: the spinner. */
const firstLoad = computed(() => props.entries.length === 0 && (props.status === 'reconnecting' || loading.value))

const emptyText = computed(() =>
  props.entries.length === 0
    ? t('controllerC3C5.processes.empty')
    : t(`controllerC3C5.processes.no${filter.value.charAt(0).toUpperCase() + filter.value.slice(1)}`),
)
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">
    <!-- Kill error banner -->
    <div
      v-if="killError"
      class="mx-3 mt-2 flex shrink-0 items-center justify-between gap-2 rounded-lg bg-destructive/10 px-3 py-2 text-sm text-destructive"
    >
      <span>{{ killError }}</span>
      <button
        type="button"
        class="relative shrink-0 cursor-pointer before:absolute before:-inset-3.5"
        :aria-label="t('controller.data.dismiss')"
        @click="emit('clear-error')"
      >
        <X class="h-4 w-4" :stroke-width="2" />
      </button>
    </div>

    <CountFilter v-model="filter" :options="filterOptions" :label="t('controllerC3C5.processes.filterLabel')" />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-6">
      <ListState :loading="firstLoad">
        <!-- Summary card -->
        <div class="ui-card mb-2 rounded-xl border border-border bg-card px-4 py-3">
          <div class="flex items-stretch gap-4">
            <!-- CPU stat -->
            <div class="flex flex-1 flex-col gap-0.5">
              <span class="text-2xs text-subtle-foreground">{{ t('controllerC3C5.processes.summary.cpu') }}</span>
              <span class="text-base font-semibold tabular-nums">{{ formatCpu(totalCpuVal) }}</span>
              <!-- CPU sparkline -->
              <svg
                v-if="cpuHistory.length >= 2"
                width="60"
                height="20"
                class="mt-1 text-primary"
                aria-hidden="true"
              >
                <polyline
                  :points="sparklinePath(cpuHistory)"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                  stroke-linejoin="round"
                  stroke-linecap="round"
                />
              </svg>
            </div>
            <!-- RAM stat -->
            <div class="flex flex-1 flex-col gap-0.5">
              <span class="text-2xs text-subtle-foreground">{{ t('controllerC3C5.processes.summary.ram') }}</span>
              <span class="text-base font-semibold tabular-nums">{{ formatRss(totalRssVal) }}</span>
              <!-- RSS sparkline -->
              <svg
                v-if="rssHistory.length >= 2"
                width="60"
                height="20"
                class="mt-1 text-primary"
                aria-hidden="true"
              >
                <polyline
                  :points="sparklinePath(rssHistory)"
                  fill="none"
                  stroke="currentColor"
                  stroke-width="1.5"
                  stroke-linejoin="round"
                  stroke-linecap="round"
                />
              </svg>
            </div>
          </div>

          <!-- Stray warning row -->
          <div
            v-if="strays.length > 0"
            class="mt-3 flex items-center justify-between gap-2 rounded-lg bg-warning/10 px-3 py-2"
          >
            <span class="text-xs text-warning-foreground">
              {{ t('controllerC3C5.processes.strayWarning', { count: strays.length, ram: formatRss(strayRssVal) }) }}
            </span>
            <button
              v-if="canManage && !cleaningUp"
              type="button"
              class="-my-2 h-11 shrink-0 cursor-pointer text-xs font-medium text-destructive hover:underline"
              @click="confirmCleanupIds = [...strays]"
            >
              {{ t('controllerC3C5.processes.cleanupAll') }}
            </button>
            <div v-else-if="cleaningUp" class="flex shrink-0 items-center gap-1 text-2xs text-subtle-foreground">
              <Loader2 class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
              {{ t('controllerC3C5.processes.cleaningUp') }}
            </div>
          </div>
        </div>

        <!-- Sort row -->
        <div class="flex items-center justify-end gap-1.5 py-2">
          <button
            v-for="s in (['rss', 'cpu'] as const)"
            :key="s"
            type="button"
            class="inline-flex items-center gap-0.5 rounded-full border px-2.5 py-1 text-2xs font-medium transition-colors cursor-pointer"
            :class="
              sort === s
                ? 'border-border bg-muted text-foreground'
                : 'border-border bg-transparent text-subtle-foreground hover:text-foreground'
            "
            :aria-pressed="sort === s"
            @click="sort = s"
          >
            {{ t(`controllerC3C5.processes.sort.${s}`) }}
            <ChevronDown v-if="sort === s" class="h-3 w-3" :stroke-width="2" />
          </button>
        </div>

        <ListState :empty="visibleEntries.length === 0" :empty-text="emptyText">
          <!-- Entry list -->
          <ul class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/60">
            <li
              v-for="entry in visibleEntries"
              :key="entry.id"
            >
              <!-- Entry header row -->
              <div
                class="flex cursor-pointer items-center gap-2.5 px-3 py-2.5"
                @click="toggleExpand(entry.id)"
              >
                <div class="min-w-0 flex-1">
                  <div class="flex items-center gap-1.5">
                    <span class="truncate text-sm font-medium">{{ entry.label }}</span>
                    <span
                      class="shrink-0 rounded-full px-1.5 py-0.5 text-2xs font-medium"
                      :class="
                        entry.state === 'active'
                          ? 'bg-success/15 text-success'
                          : 'bg-muted text-subtle-foreground'
                      "
                    >
                      {{ t(`controllerC3C5.processes.state.${entry.state}`, entry.state) }}
                    </span>
                  </div>
                  <div class="text-2xs text-subtle-foreground truncate tabular-nums">
                    <span v-if="entry.project_name">{{ entry.project_name }} · </span>
                    <span v-if="entry.pid">{{ t('controllerC3C5.processes.pid', { pid: entry.pid }) }} · </span>
                    <span>{{ uptimeLabel(entry.uptime_secs) }}</span>
                    <span v-if="entry.cpu > 0"> · {{ formatCpu(entry.cpu) }}</span>
                    <span v-if="entry.rss_kb > 0"> · {{ formatRss(entry.rss_kb) }}</span>
                  </div>
                </div>

                <!-- Right side: stop button + expand chevron -->
                <div class="flex shrink-0 items-center gap-1">
                  <!-- Per-entry stop (only shown when not already killing) -->
                  <div
                    v-if="killing.has(entry.id)"
                    class="flex items-center gap-1 text-2xs text-subtle-foreground"
                  >
                    <Loader2 class="h-3.5 w-3.5 animate-spin" :stroke-width="2" />
                    {{ t('controllerC3C5.processes.killing') }}
                  </div>
                  <button
                    v-else
                    type="button"
                    class="-my-1 h-11 shrink-0 rounded-md px-3 text-xs font-medium text-destructive hover:bg-destructive/10 transition-colors cursor-pointer"
                    @click.stop="openKillConfirm(entry.id)"
                  >
                    {{ t('controllerC3C5.processes.stopGroup') }}
                  </button>

                  <!-- Open session (run entries only) -->
                  <button
                    v-if="entry.kind === 'run' && entry.run_id"
                    type="button"
                    class="-my-1 h-11 shrink-0 rounded-md px-2 text-xs font-medium text-primary hover:bg-primary/10 transition-colors cursor-pointer"
                    @click.stop="emit('open-session', entry.run_id!)"
                  >
                    {{ t('controllerC3C5.processes.openSession') }}
                  </button>

                  <ChevronUp v-if="expanded.has(entry.id)" class="h-4 w-4 text-subtle-foreground" :stroke-width="2" />
                  <ChevronDown v-else class="h-4 w-4 text-subtle-foreground" :stroke-width="2" />
                </div>
              </div>

              <!-- Expanded: child process tree -->
              <ul
                v-if="expanded.has(entry.id) && entry.processes.length > 0"
                class="border-t border-border/20 bg-muted/20"
              >
                <li
                  v-for="proc in entry.processes"
                  :key="proc.pid"
                  class="flex items-center gap-2 px-4 py-1.5 border-b border-border/10 last:border-0"
                >
                  <!-- Indent marker for children -->
                  <div
                    class="shrink-0 w-3 text-subtle-foreground/40 text-2xs text-center select-none"
                    :class="proc.is_root ? '' : 'pl-1'"
                  >
                    {{ proc.is_root ? '●' : '○' }}
                  </div>

                  <div class="min-w-0 flex-1">
                    <!-- Command line (monospace) -->
                    <div class="truncate font-mono text-2xs text-foreground" :title="proc.command">
                      {{ proc.command || '…' }}
                    </div>
                    <div class="text-2xs text-subtle-foreground tabular-nums">
                      PID {{ proc.pid }}
                      <span v-if="proc.cpu > 0"> · {{ formatCpu(proc.cpu) }}</span>
                      <span v-if="proc.rss_kb > 0"> · {{ formatRss(proc.rss_kb) }}</span>
                    </div>
                  </div>

                  <!-- Per-pid stop button (tap-twice confirm) -->
                  <template v-if="canManage">
                    <div
                      v-if="killingPids.has(proc.pid)"
                      class="flex shrink-0 items-center gap-1 text-2xs text-subtle-foreground"
                    >
                      <Loader2 class="h-3 w-3 animate-spin" :stroke-width="2" />
                    </div>
                    <button
                      v-else
                      type="button"
                      class="shrink-0 rounded-md px-2 py-1 text-2xs font-medium transition-colors cursor-pointer"
                      :class="
                        armedPid === proc.pid
                          ? 'bg-destructive/15 text-destructive'
                          : 'text-subtle-foreground hover:text-destructive hover:bg-destructive/10'
                      "
                      @click.stop="handleKillPid(proc.pid)"
                    >
                      {{ armedPid === proc.pid ? t('controllerC3C5.processes.killPidArmed') : t('controllerC3C5.processes.killPid') }}
                    </button>
                  </template>
                </li>
              </ul>
            </li>
          </ul>
        </ListState>
      </ListState>
    </main>

    <!-- Confirm stop-group sheet -->
    <ControllerSheet
      v-if="confirmKillId !== null"
      role="alertdialog"
      :title="t('controllerC3C5.processes.killConfirm')"
      :closable="false"
      @close="closeKillConfirm"
    >
      <p class="px-4 pb-3 text-sm text-muted-foreground">{{ t('controllerC3C5.processes.killConfirmBody') }}</p>
      <div class="grid gap-2 px-4 pb-2">
        <Button variant="destructive" class="h-11 w-full" @click="confirmKill">
          {{ t('controllerC3C5.processes.killConfirmAction') }}
        </Button>
        <Button variant="outline" class="h-11 w-full" @click="closeKillConfirm">
          {{ t('controllerC3C5.processes.killCancel') }}
        </Button>
      </div>
    </ControllerSheet>

    <!-- Confirm cleanup sheet -->
    <ControllerSheet
      v-if="confirmCleanupIds !== null"
      role="alertdialog"
      :title="t('controllerC3C5.processes.cleanupConfirm', { count: confirmCleanupIds.length })"
      :closable="false"
      @close="confirmCleanupIds = null"
    >
      <p class="px-4 pb-3 text-sm text-muted-foreground">{{ t('controllerC3C5.processes.cleanupConfirmBody') }}</p>
      <div class="grid gap-2 px-4 pb-2">
        <Button variant="destructive" class="h-11 w-full" @click="confirmCleanup">
          {{ t('controllerC3C5.processes.cleanupAll') }}
        </Button>
        <Button variant="outline" class="h-11 w-full" @click="confirmCleanupIds = null">
          {{ t('controllerC3C5.processes.killCancel') }}
        </Button>
      </div>
    </ControllerSheet>
  </div>
</template>
