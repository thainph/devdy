<script setup lang="ts">
/**
 * Dashboard pane for the Remote Control desktop layout: the shared
 * DashboardLayout over controller-store data (createDashboardSource), and in
 * its history column the desktop's History (HistoryPanel: search, Unread
 * filter, mark all read with Undo, paging, the full rows) over the Host's
 * `run_menu` actions, with the shared web session menu on a right-click.
 *
 * An older Host without `run_menu` gets the plain recent-runs list instead.
 * "Open stats": the web has no Stats screen, so the quota tile opens the quota
 * sheet.
 */
import { computed, onBeforeUnmount, onMounted, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import '@/components/dashboard/runtime.css'
import DashboardLayout from '@/components/dashboard/DashboardLayout.vue'
import HistoryPanel from '@/components/dashboard/HistoryPanel.vue'
import type { PaneProps, PaneEmits } from '@/controller/desktop/panes'
import { useControllerSession } from '@/controller/session'
import { paneKeyOf } from '@/lib/remoteDesktop/surfaceHash'
import { createDashboardSource, createWebHistorySource } from '@/controller/desktop/sources/dashboard'
import { isRunning, listedRunTitle, listedRunStatus } from '@/lib/remoteDashboard'
import { parseTime } from '@/lib/runtimeDashboard'
import { historyTitle, type HistoryRun } from '@/lib/runHistory'
import { targetFromHistory, type WebRunTarget } from '@/lib/remoteDesktop/runMenuTarget'
import { cleanupLeftoversCmd, FEATURE_PROCESSES_V2, hostHas } from '@/controller/protocol'
import type { RunInfo } from '@/controller/protocol'
import { useConfirm } from '@/composables/useConfirm'
import { usePrompt } from '@/composables/usePrompt'
import { useToast } from '@/composables/useToast'
import { createRunMenuApi, menuPoint } from '../runMenu'
import WebSessionMenu from '../WebSessionMenu.vue'

defineOptions({ name: 'DashboardPane' })

const props = defineProps<PaneProps>()
const emit = defineEmits<PaneEmits>()

const { t } = useI18n()
const session = useControllerSession()
const { confirm, state: confirmState } = useConfirm()
const { state: promptState } = usePrompt()
const { toast } = useToast()
const api = createRunMenuApi(session)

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

// ── Resources tile → the Processes page (on its leftovers when asked) ────────
function openProcesses(filter?: 'leftovers') {
  emit('open-surface', 'processes', filter ? { from: 'dashboard', filter } : { from: 'dashboard' })
}

// ── Cleanup (the Background processes action), as the desktop's ─────────────
const cleaning = ref(false)
async function onCleanUp() {
  if (cleaning.value) return
  const leftovers = session.runStore.state.processList.filter((e) => e.state !== 'active')
  const ids = leftovers.map((e) => e.id)
  if (!ids.length || !hostHas(session.hostFeatures.value, FEATURE_PROCESSES_V2)) {
    toast.info(t('processes.toast.nothingStopped'))
    return
  }
  const n = leftovers.reduce((sum, e) => sum + Math.max(1, e.processes?.length ?? 0), 0)
  const ok = await confirm({
    title: t('processes.confirm.stopLeftoversTitle'),
    message: t('processes.confirm.stopLeftoversMessage', { n }, n),
    confirmLabel: t('processes.stopAllLeftovers'),
  })
  if (!ok) return
  cleaning.value = true
  try {
    const stopped = await new Promise<number>((resolve, reject) => {
      const sent = session.send(cleanupLeftoversCmd(ids), (accepted, reason, _r, _i, count) => {
        if (accepted) resolve(count ?? ids.length)
        else reject(new Error(session.friendlyNotice(reason ?? 'rejected')))
      })
      if (!sent) reject(new Error(session.friendlyNotice('connection_lost')))
    })
    if (stopped > 0) toast.success(t('processes.toast.stopped', { n: stopped }, stopped))
    else toast.info(t('processes.toast.nothingStopped'))
  } catch (e) {
    toast.error(t('processes.toast.failed', { error: e instanceof Error ? e.message : String(e) }))
  } finally {
    cleaning.value = false
  }
}

const src = createDashboardSource(session, openSession)

// ── History (host feature `run_menu`) ────────────────────────────────────────
const historySource = createWebHistorySource(session, api)
const NO_LIVE_UNREAD: ReadonlySet<string> = new Set()
const history = ref<InstanceType<typeof HistoryPanel> | null>(null)

function openHistory(r: HistoryRun) {
  openSession(r.runId, r.projectId)
}

const menu = ref<{ open: boolean; x: number; y: number; target: WebRunTarget | null }>({ open: false, x: 0, y: 0, target: null })
function openMenu(r: HistoryRun, e: MouseEvent, unread: boolean | null) {
  if (!api.canAct.value) return
  menu.value = { open: true, ...menuPoint(e), target: targetFromHistory(r, historyTitle(r) ?? t('dashboard.untitled'), !!unread) }
}
/** A running row of the tray (a worker's too): the same menu, its read state not offered. */
function openSessionMenu(id: string, e: MouseEvent) {
  if (!api.canAct.value) return
  const { runList, workerList } = session.runStore.state
  const run = runList.find((r) => r.id === id) ?? workerList.find((r) => r.id === id)
  if (!run) return
  menu.value = {
    open: true,
    ...menuPoint(e),
    target: {
      runId: run.id,
      projectId: run.project_id,
      name: listedRunTitle(run) ?? run.title ?? t('dashboard.untitled'),
      title: run.title?.trim() || null,
      runType: run.type,
      live: isRunning(run),
      status: listedRunStatus(run),
      pinned: !!run.pinned,
      protected: !!run.protected,
      unread: null,
      webUrl: run.web_url ?? null,
    },
  }
}
function closeMenu() {
  menu.value = { ...menu.value, open: false }
}
/** The menu's "Open": as a click on the row (it stops reading as unread). */
function onMenuOpen(s: WebRunTarget) {
  history.value?.markOne(s.runId, false)
  openSession(s.runId, s.projectId ?? undefined)
}

// Keyboard shortcuts (j / k / n / Enter) stay off while a dialog is up.
const dialogOpen = computed(() => confirmState.open || promptState.open)

// ── Fallback for an older Host: non-live runs from run_list, newest first ────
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

function historyStatusKey(run: RunInfo): 'done' | 'failed' | 'cancelled' | 'interrupted' {
  const s = listedRunStatus(run)
  if (s === 'cancelled' || s === 'interrupted') return s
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
    :activity="src.activity.value"
    :loaded="true"
    :load-error="src.loadError.value"
    :cleaning="cleaning"
    :confirm-open="dialogOpen"
    :focused="props.focused"
    :has-snapshot="true"
    :web-mode="!api.hasMenu.value"
    :open-stats-label="t('controller.quota.open')"
    @open-session="openSession"
    @menu="openSessionMenu"
    @open-processes="openProcesses"
    @clean-up="onCleanUp"
    @open-stats="openStats"
    @focus-search="history?.focusSearch()"
  >
    <template #history>
      <HistoryPanel
        v-if="api.hasMenu.value"
        ref="history"
        :now="now"
        :live-unread="NO_LIVE_UNREAD"
        :source="historySource"
        :menu-run-id="menu.open ? (menu.target?.runId ?? null) : null"
        @open="openHistory"
        @menu="openMenu"
      />
      <section v-else class="rt-tray flex min-w-0 flex-col gap-1 p-1.5" :aria-label="t('dashboard.history.title')">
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
              <div class="flex min-w-0 gap-1.5 text-meta text-muted-foreground">
                <span class="truncate">{{ run.project_name }}</span>
                <template v-if="run.worker_count">
                  <span class="opacity-45" aria-hidden="true">·</span>
                  <span class="shrink-0">{{ t('dashboard.history.workers', { n: run.worker_count }, run.worker_count) }}</span>
                </template>
              </div>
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

    <template #overlay>
      <WebSessionMenu
        :open="menu.open"
        :x="menu.x"
        :y="menu.y"
        :target="menu.target"
        :api="api"
        @close="closeMenu"
        @open="onMenuOpen"
        @read="(s, unread) => history?.markOne(s.runId, unread)"
        @changed="history?.refresh()"
        @deleted="(id) => history?.remove(id)"
      />
    </template>
  </DashboardLayout>
</template>
