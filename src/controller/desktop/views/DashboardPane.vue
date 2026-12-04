<script setup lang="ts">
/**
 * Dashboard pane for the Remote Control desktop layout. Wraps the shared
 * DashboardLayout, supplies controller-store data via createDashboardSource,
 * and fills the history slot with a simple list of recent non-live runs.
 */
import { computed } from 'vue'
import { useI18n } from 'vue-i18n'
import '@/components/dashboard/runtime.css'
import DashboardLayout from '@/components/dashboard/DashboardLayout.vue'
import type { PaneProps, PaneEmits } from '@/controller/desktop/panes'
import { useControllerSession } from '@/controller/session'
import { useSurfaceRouter } from '@/controller/desktop/surfaceRouter'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { createDashboardSource } from '@/controller/desktop/sources/dashboard'
import { isRunning, listedRunTitle, listedRunStatus } from '@/lib/remoteDashboard'
import { parseTime } from '@/lib/runtimeDashboard'
import type { RunInfo } from '@/controller/protocol'

defineOptions({ name: 'DashboardPane' })

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const router = useSurfaceRouter()

function openSession(runId: string, projectId?: string) {
  router.openSession(runId, projectId)
  emit('open-session', runId, projectId)
}

function openStats() {
  session.quotaCtx.sheetOpen.value = true
}

const src = createDashboardSource(session, openSession)

// ── Web history: non-live runs from run_list, newest first ───────────────────
const historyRuns = computed(() =>
  session.runStore.state.runList
    .filter((r) => !isRunning(r))
    .slice()
    .sort((a, b) => (parseTime(b.finished_at ?? b.updated_at ?? b.created_at) ?? 0) - (parseTime(a.finished_at ?? a.updated_at ?? a.created_at) ?? 0))
    .slice(0, 30),
)

function runDisplayTitle(run: RunInfo): string {
  return listedRunTitle(run) ?? run.title ?? t('dashboard.untitled')
}

function runDisplayStatus(run: RunInfo): string {
  return listedRunStatus(run)
}

function ago(run: RunInfo): string {
  const ts = parseTime(run.finished_at ?? run.updated_at ?? run.created_at)
  if (!ts) return ''
  const diff = Math.max(0, Date.now() - ts)
  const mins = Math.floor(diff / 60_000)
  if (mins < 1) return t('dashboard.history.ago.now')
  if (mins < 60) return t('dashboard.history.ago.minutes', { n: mins }, mins)
  const hrs = Math.floor(mins / 60)
  if (hrs < 24) return t('dashboard.history.ago.hours', { n: hrs }, hrs)
  const days = Math.floor(hrs / 24)
  if (days === 1) return t('dashboard.history.ago.yesterday')
  return t('dashboard.history.ago.days', { n: days }, days)
}
</script>

<template>
  <DashboardLayout
    :data-pane-key="paneKeyOf(props.surface)"
    :sessions="src.sessions.value"
    :now="Date.now()"
    :quotas="src.quotas.value"
    :resources="src.resources.value"
    :today="src.today.value"
    :activity="[]"
    :loaded="true"
    @open-session="openSession"
    @menu="() => {}"
    @open-processes="emit('open-surface', 'processes')"
    @clean-up="() => {}"
    @open-stats="openStats"
    @focus-search="() => {}"
  >
    <template #history>
      <section class="rt-tray flex min-w-0 flex-col gap-1 p-1.5" :aria-label="t('dashboard.history.title')">
        <div class="flex min-h-7 items-center gap-2 pt-1 pr-1 pb-0.5 pl-2">
          <h2 class="text-body font-bold">{{ t('dashboard.history.title') }}</h2>
        </div>

        <div class="flex min-h-[240px] flex-1 flex-col gap-0.5">
          <p v-if="!historyRuns.length" class="px-2 py-3 text-meta text-muted-foreground">
            {{ t('dashboard.history.empty') }}
          </p>

          <button
            v-for="run in historyRuns"
            :key="run.id"
            type="button"
            class="rt-row group flex w-full items-center gap-2.5 rounded-lg px-2.5 py-2 text-left hover:bg-muted/60"
            @click="openSession(run.id, run.project_id)"
          >
            <div class="min-w-0 flex-1">
              <div class="truncate text-body font-medium">{{ runDisplayTitle(run) }}</div>
              <div class="text-meta text-muted-foreground">{{ run.project_name }}</div>
            </div>
            <div class="shrink-0 text-right">
              <div class="text-meta" :class="runDisplayStatus(run) === 'error' || runDisplayStatus(run) === 'failed' ? 'text-destructive' : 'text-muted-foreground'">
                {{ t(`dashboard.history.status.${runDisplayStatus(run) === 'error' ? 'failed' : runDisplayStatus(run) === 'done' ? 'done' : runDisplayStatus(run) === 'cancelled' ? 'cancelled' : 'done'}`) }}
              </div>
              <div class="text-2xs text-muted-foreground">{{ ago(run) }}</div>
            </div>
          </button>
        </div>
      </section>
    </template>
  </DashboardLayout>
</template>
