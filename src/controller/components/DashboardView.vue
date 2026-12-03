<script setup lang="ts">
/**
 * C3 — Compact Dashboard (read-only).
 * Shows running sessions grouped as conductors (with worker badge) and
 * standalone runs, plus the quota tiles.  All data comes in as props
 * (backend-agnostic like the other controller views).
 *
 * Pull-to-refresh is intentionally a button: mobile `overscroll` on a
 * `scroll-auto` container is unreliable across browsers.
 */
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Loader2, RefreshCw } from 'lucide-vue-next'
import SessionPlanUsageBar from './SessionPlanUsageBar.vue'
import type { ClaudeAccountUsage, PlanBudget, RunInfo } from '../protocol'
import type { ConnStatus } from '../connection'

const props = defineProps<{
  status: ConnStatus
  runs: RunInfo[]
  pendingRunIds: string[]
  claudeBudget: PlanBudget | null
  codexBudget: PlanBudget | null
  claudeAccount: string | null
  claudeAccounts: ClaudeAccountUsage[]
}>()

const emit = defineEmits<{
  open: [runId: string]
  refresh: []
}>()

const { t, locale } = useI18n()

/** Running sessions only. */
const running = computed(() => props.runs.filter((r) => r.status === 'running'))

/** Conductors (runs with workers) in the running list. */
const conductors = computed(() => running.value.filter((r) => (r.worker_count ?? 0) > 0))

/** Standalone running runs (no workers). */
const standalone = computed(() => running.value.filter((r) => (r.worker_count ?? 0) === 0))

/** Elapsed since `created_at`, refreshed once per minute. */
const now = ref(Date.now())
let tick: ReturnType<typeof setInterval> | null = null
onMounted(() => {
  tick = setInterval(() => { now.value = Date.now() }, 30_000)
})
onUnmounted(() => { if (tick) clearInterval(tick) })

function elapsedLabel(run: RunInfo): string {
  const start = new Date(run.created_at).getTime()
  if (isNaN(start)) return ''
  const ms = now.value - start
  const totalMinutes = Math.max(0, Math.floor(ms / 60_000))
  const hours = Math.floor(totalMinutes / 60)
  const minutes = totalMinutes % 60
  if (hours > 0) return `${hours}h${minutes > 0 ? `${minutes}m` : ''}`
  if (minutes > 0) return `${minutes}m`
  return '<1m'
}

function engineLabel(run: RunInfo): string {
  const parts: string[] = [run.engine]
  if (run.title) parts.unshift(run.title.trim())
  return parts.join(' · ')
}

const loading = computed(
  () => props.status === 'reconnecting' && running.value.length === 0,
)

const rtf = computed(() => new Intl.RelativeTimeFormat(locale.value, { numeric: 'auto' }))
void rtf.value // suppress unused warning
</script>

<template>
  <div class="flex h-full min-h-0 flex-col overflow-auto text-foreground">
    <!-- Quota bar -->
    <SessionPlanUsageBar
      :claude="claudeBudget"
      :codex="codexBudget"
      :claude-account="claudeAccount"
      :claude-accounts="claudeAccounts"
    />

    <!-- Refresh + loading -->
    <div class="flex items-center justify-between px-3 pt-3 pb-1">
      <h2 class="text-2xs font-medium uppercase tracking-wider text-subtle-foreground">
        {{ t('controllerC3C5.dashboard.running') }}
      </h2>
      <button
        type="button"
        class="-mr-2 -my-2 flex h-11 items-center gap-1 px-2 text-2xs text-subtle-foreground hover:text-foreground transition-colors cursor-pointer"
        @click="emit('refresh')"
      >
        <RefreshCw class="h-3.5 w-3.5" :stroke-width="2" />
        {{ t('controllerC3C5.dashboard.refresh') }}
      </button>
    </div>

    <!-- Loading -->
    <div v-if="loading" class="flex items-center gap-2 px-3 py-4 text-sm text-subtle-foreground">
      <Loader2 class="h-4 w-4 animate-spin" :stroke-width="2" />
      {{ t('controllerC3C5.dashboard.loading') }}
    </div>

    <!-- Empty -->
    <p
      v-else-if="running.length === 0"
      class="px-3 py-4 text-center text-sm text-subtle-foreground"
    >
      {{ t('controllerC3C5.dashboard.noRuns') }}
    </p>

    <!-- Conductor runs -->
    <template v-if="conductors.length > 0">
      <button
        v-for="run in conductors"
        :key="run.id"
        class="w-full flex items-start gap-2.5 px-3 py-2.5 text-left border-b border-border/40 hover:bg-accent transition-colors cursor-pointer"
        @click="emit('open', run.id)"
      >
        <Loader2 class="mt-0.5 shrink-0 h-4 w-4 animate-spin text-warning" :stroke-width="2" />
        <span class="min-w-0 flex-1">
          <span class="flex items-center gap-1.5">
            <span class="block text-sm font-medium truncate">
              {{ run.title?.trim() || run.project_name || run.id.slice(0, 8) }}
            </span>
            <span
              v-if="pendingRunIds.includes(run.id)"
              class="shrink-0 h-2 w-2 rounded-full bg-warning"
              :title="t('controllerC3C5.dashboard.awaiting')"
            />
          </span>
          <span class="block text-2xs text-subtle-foreground truncate">
            {{ run.project_name }} · {{ engineLabel(run) }}
          </span>
          <span class="block text-2xs text-subtle-foreground tabular-nums">
            {{
              (run.workers_running ?? 0) > 0
                ? t('controllerC3C5.dashboard.conductorRunning', { count: run.worker_count, running: run.workers_running }, run.worker_count ?? 0)
                : t('controllerC3C5.dashboard.conductor', { count: run.worker_count }, run.worker_count ?? 0)
            }}
            · {{ elapsedLabel(run) }}
          </span>
        </span>
      </button>
    </template>

    <!-- Standalone running runs -->
    <button
      v-for="run in standalone"
      :key="run.id"
      class="w-full flex items-start gap-2.5 px-3 py-2.5 text-left border-b border-border/40 hover:bg-accent transition-colors cursor-pointer"
      @click="emit('open', run.id)"
    >
      <Loader2 class="mt-0.5 shrink-0 h-4 w-4 animate-spin text-warning" :stroke-width="2" />
      <span class="min-w-0 flex-1">
        <span class="flex items-center gap-1.5">
          <span class="block text-sm font-medium truncate">
            {{ run.title?.trim() || run.project_name || run.id.slice(0, 8) }}
          </span>
          <span
            v-if="pendingRunIds.includes(run.id)"
            class="shrink-0 h-2 w-2 rounded-full bg-warning"
            :title="t('controllerC3C5.dashboard.awaiting')"
          />
        </span>
        <span class="block text-2xs text-subtle-foreground truncate">
          {{ run.project_name }} · {{ engineLabel(run) }}
        </span>
        <span class="block text-2xs text-subtle-foreground tabular-nums">
          {{ elapsedLabel(run) }}
        </span>
      </span>
    </button>
  </div>
</template>
