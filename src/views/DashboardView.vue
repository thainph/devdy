<script setup lang="ts">
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { useRouter } from 'vue-router'
import '@/components/dashboard/runtime.css'
import DashboardLayout from '@/components/dashboard/DashboardLayout.vue'
import HistoryList from '@/components/dashboard/HistoryList.vue'
import { Button } from '@/components/ui'
import { useRuntimeDashboard } from '@/composables/useRuntimeDashboard'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { useBackgroundProcessesStore } from '@/stores/backgroundProcesses'
import { useEnginesStore, type EngineId } from '@/stores/engines'
import { useAppSettingsStore } from '@/stores/appSettings'
import { triggerMenuAction } from '@/lib/appMenu'
import { strayIds } from '@/lib/backgroundProcesses'
import { openSessionWindow } from '@/lib/sessionWindow'
import type { HistoryRun } from '@/lib/runHistory'
import SessionMenu, { menuPoint, type SessionMenuTarget } from '@/components/dashboard/SessionMenu.vue'
defineOptions({ name: 'DashboardView' })

const { t } = useI18n()
const router = useRouter()
const { confirm, state: confirmState } = useConfirm()
const { toast } = useToast()
const live = useLiveRunsStore()
const tabs = useWorkspaceTabsStore()
const bgProcs = useBackgroundProcessesStore()
const engines = useEnginesStore()
const appSettings = useAppSettingsStore()
const dash = useRuntimeDashboard()

const newSessionBlockedByEngine = computed((): string | null => {
  const eng = (appSettings.settings?.default_engine ?? 'claude') as EngineId
  if (eng === 'claude' && !engines.canRunClaude) return 'engines.tooltip.needsEngine'
  if (eng === 'codex' && !engines.canRunCodex) return 'engines.tooltip.needsCodex'
  return null
})

/** Finished runs this window flagged that the user has not opened yet. */
const liveUnread = computed(() => {
  const ids = new Set<string>()
  live.sessions.forEach((s, id) => {
    if (s.notifyDone && s.status !== 'running') ids.add(id)
  })
  return ids
})

// ── Opening things ───────────────────────────────────────────────────────────
function openRun(projectId: string, runId: string, where: 'window' | 'main' = 'window') {
  live.markSeen(runId)
  if (where === 'window') {
    void openSessionWindow(projectId, runId).catch((e) => toast.error(String(e)))
    return
  }
  tabs.open(projectId, runId)
  router.push({ name: 'project-run-detail', params: { projectId, runId } }).catch(() => {})
}

function onOpenSession(runId: string, projectId?: string) {
  const s = dash.sessions.value.find((x) => x.runId === runId || x.id === runId)
  const pid = projectId ?? s?.projectId
  if (pid) openRun(pid, runId)
}

function openHistory(r: HistoryRun, where: 'window' | 'main') {
  openRun(r.projectId, r.runId, where)
}

// ── Session menu (right-click on a running row) ─────────────────────────────
const menu = ref<{ open: boolean; x: number; y: number; target: SessionMenuTarget | null }>({ open: false, x: 0, y: 0, target: null })

function openMenu(id: string, e: MouseEvent) {
  const s = dash.sessions.value.find((x) => x.id === id)
  if (!s) return
  menu.value = {
    open: true,
    ...menuPoint(e),
    target: {
      runId: s.runId,
      projectId: s.projectId,
      name: s.title,
      runType: s.runType ?? 'session',
      refNumber: s.refNumber,
      repoPath: s.repoPath,
      repoProvider: s.repoProvider,
      title: s.title,
      pinned: s.pinned,
      protected: s.protected,
      live: s.live,
      deletable: false,
      unread: null,
    },
  }
}
function closeMenu() {
  menu.value = { ...menu.value, open: false }
}

// ── Resources tile → the Processes screen ───────────────────────────────────
function openProcesses(filter?: 'leftovers') {
  router.push({ name: 'processes', query: { from: 'dashboard', filter } }).catch(() => {})
}

// ── Cleanup (the Background processes action) ────────────────────────────────
const cleaning = ref(false)
async function cleanUp() {
  if (cleaning.value) return
  cleaning.value = true
  try {
    await bgProcs.refresh()
    const entries = bgProcs.snapshot?.entries ?? []
    const ids = strayIds(entries)
    const n = entries.filter((e) => e.state !== 'active').reduce((sum, e) => sum + e.processes.length, 0)
    if (!ids.length) {
      toast.info(t('processes.toast.nothingStopped'))
      return
    }
    const ok = await confirm({
      title: t('processes.confirm.stopLeftoversTitle'),
      message: t('processes.confirm.stopLeftoversMessage', { n }, n),
      confirmLabel: t('processes.stopAllLeftovers'),
    })
    if (!ok) return
    const stopped = await bgProcs.stopEntries(ids, false)
    if (stopped > 0) toast.success(t('processes.toast.stopped', { n: stopped }, stopped))
    else toast.info(t('processes.toast.nothingStopped'))
    void dash.refresh()
  } catch (e) {
    toast.error(t('processes.toast.failed', { error: String(e) }))
  } finally {
    cleaning.value = false
  }
}

const history = ref<InstanceType<typeof HistoryList> | null>(null)
</script>

<template>
  <DashboardLayout
    :sessions="dash.sessions.value"
    :now="dash.now.value"
    :quotas="dash.quotas.value"
    :resources="dash.resources.value"
    :today="dash.today.value"
    :activity="dash.activity.value"
    :loaded="dash.loaded.value"
    :load-error="dash.loadError.value"
    :has-snapshot="dash.hasSnapshot.value"
    :snapshot-stale="dash.snapshotStale.value"
    :cleaning="cleaning"
    :confirm-open="confirmState.open"
    @open-session="onOpenSession"
    @menu="openMenu"
    @open-processes="openProcesses"
    @clean-up="cleanUp"
    @open-stats="router.push({ name: 'stats' }).catch(() => {})"
    @focus-search="history?.focusSearch()"
  >
    <template #header-actions>
      <Button
        size="xs"
        :disabled="!!newSessionBlockedByEngine"
        :title="newSessionBlockedByEngine ? t(newSessionBlockedByEngine) : undefined"
        @click="() => triggerMenuAction('file.newSession')"
      >{{ t('dashboard.newSession') }}</Button>
    </template>

    <template #history>
      <HistoryList ref="history" :now="dash.now.value" :live-unread="liveUnread" @open="openHistory" />
    </template>

    <template #overlay>
      <SessionMenu
        :open="menu.open"
        :x="menu.x"
        :y="menu.y"
        :target="menu.target"
        @close="closeMenu"
        @open-run="(s, where) => openRun(s.projectId, s.runId, where)"
        @changed="dash.refresh()"
      />
    </template>
  </DashboardLayout>
</template>
