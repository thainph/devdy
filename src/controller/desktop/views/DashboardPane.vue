<script setup lang="ts">
/**
 * Dashboard pane for the Remote Control desktop layout. Wraps the shared
 * DashboardLayout, supplies controller-store data via createDashboardSource,
 * and fills the history slot with a simple list of recent non-live runs.
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import '@/components/dashboard/runtime.css'
import DashboardLayout from '@/components/dashboard/DashboardLayout.vue'
import type { PaneProps, PaneEmits } from '@/controller/desktop/panes'
import { useControllerSession } from '@/controller/session'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { createDashboardSource } from '@/controller/desktop/sources/dashboard'
import { isRunning, listedRunTitle, listedRunStatus } from '@/lib/remoteDashboard'
import { parseTime } from '@/lib/runtimeDashboard'
import { cleanupLeftoversCmd } from '@/controller/protocol'
import type { RunInfo } from '@/controller/protocol'
import { useConfirm } from '@/composables/useConfirm'

defineOptions({ name: 'DashboardPane' })

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const { confirm } = useConfirm()

// Fix 8d: only emit — DesktopShell's @open-session="router.openSession" handles navigation.
function openSession(runId: string, projectId?: string) {
  emit('open-session', runId, projectId)
}

function openStats() {
  session.quotaCtx.sheetOpen.value = true
}

// Fix 8b: tick now on a 30s timer so relative timestamps stay fresh.
const now = ref(Date.now())
let nowTimer: ReturnType<typeof setInterval>
onMounted(() => { nowTimer = setInterval(() => { now.value = Date.now() }, 30_000) })
onBeforeUnmount(() => clearInterval(nowTimer))

// Fix 4: clean button with confirm then cleanupLeftoversCmd.
async function onCleanUp() {
  const ids = session.runStore.state.processList
    .filter((e) => e.state !== 'active')
    .map((e) => e.id)
  if (!ids.length) return
  const ok = await confirm({
    title: t('processes.confirm.stopLeftoversTitle'),
    message: t('processes.confirm.stopLeftoversMessage', { n: ids.length }, ids.length),
    confirmLabel: t('processes.stopAllLeftovers'),
  })
  if (!ok) return
  session.send(cleanupLeftoversCmd(ids))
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

function historyStatusKey(run: RunInfo): 'done' | 'failed' | 'cancelled' {
  const s = listedRunStatus(run)
  if (s === 'cancelled') return 'cancelled'
  if (s === 'failed' || s === 'error') return 'failed'
  return 'done'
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
    :now="now"
    :quotas="src.quotas.value"
    :resources="src.resources.value"
    :today="src.today.value"
    :activity="[]"
    :loaded="true"
    :focused="props.focused"
    :web-mode="true"
    :open-stats-label="t('controller.quota.open')"
    @open-session="openSession"
    @menu="() => {}"
    @open-processes="(_f) => emit('open-surface', 'processes')"
    @clean-up="onCleanUp"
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
              <div class="text-meta" :class="historyStatusKey(run) === 'failed' ? 'text-destructive' : 'text-muted-foreground'">
                {{ t(`dashboard.history.status.${historyStatusKey(run)}`) }}
              </div>
              <div class="text-2xs text-muted-foreground">{{ ago(run) }}</div>
            </div>
          </button>
        </div>
      </section>
    </template>
  </DashboardLayout>
</template>
