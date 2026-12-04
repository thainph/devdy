<script setup lang="ts">
import { computed, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { revealItemInDir } from '@tauri-apps/plugin-opener'
import router from '@/router'
import { useToast } from '@/composables/useToast'
import WorkspaceTabsBar from '@/components/shell/WorkspaceTabsBar.vue'
import { buildTabMenu, type TabMenuAction, type TabMenuEntry } from '@/components/shell/tabMenu'
import { tabEntryKey, useWorkspaceTabsStore, type TabColor, type TabEntry } from '@/stores/workspaceTabs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { useProjectsStore } from '@/stores/projects'
import { useRunsStore } from '@/stores/runs'
import { entryLabel } from '@/lib/tabMeta'
import { activityRank, sortByActivity } from '@/lib/tabSort'
import { popOutSurface, routedKey } from '@/lib/surfaceOpen'
import {
  canOpenInRightHalf,
  canSplit,
  closeEntriesRightOf,
  closeEntry,
  closeIdleEntries,
  closeOtherEntries,
  entriesRightOf,
  idleEntries,
  openInRightHalf,
  selectEntry,
  toggleSplit,
} from '@/lib/tabActions'

/**
 * The shared tab strip of the main window: one tab per open PROJECT (its runs
 * are switched from RunView's History list; the tab returns to the last-viewed
 * run), PAGE (Dashboard, Settings…) and SURFACE — PR Inbox, Calendar, Slack
 * threads, Todos, a file… shown in this window instead of their own
 * (lib/surfaces). A surface tab can pop out into its own window.
 *
 * Split view is a mode, toggled by the button at the strip's right edge (⌘\): on,
 * a session tab shows in the left half and any other tab in the right half
 * (lib/tabActions). Both tabs on screen are marked, the focused one lifted.
 *
 * Aggregate live status (any run streaming / awaiting permission) is read from
 * liveRuns. The strip itself is shell/WorkspaceTabsBar (shared with the Remote
 * Control web client); this container owns the store and the actions.
 */

const { t } = useI18n()
const tabsStore = useWorkspaceTabsStore()
const live = useLiveRunsStore()
const projectsStore = useProjectsStore()
const runsStore = useRunsStore()
const { toast } = useToast()

/** The tab the router shows (reactive: reads the router's current route). */
const routed = computed(() => routedKey())

function isActive(e: TabEntry): boolean {
  const key = tabEntryKey(e)
  if (tabsStore.isSplit) {
    return tabsStore.focusedPane === 'right' ? key === tabsStore.splitId : key === routed.value
  }
  return key === routed.value
}

/** Shown in the half that doesn't have the focus — dimmer than active, still marked. */
function isVisible(e: TabEntry): boolean {
  const key = tabEntryKey(e)
  return key === routed.value || key === tabsStore.splitId
}

function look(e: TabEntry): 'active' | 'visible' | 'idle' {
  return isActive(e) ? 'active' : isVisible(e) ? 'visible' : 'idle'
}

function projectName(projectId: string): string {
  return projectsStore.projects.find((p) => p.id === projectId)?.name ?? t('misc.tabs.project')
}

function label(e: TabEntry): string {
  return entryLabel(e, t, projectName)
}

interface ProjectState {
  running: boolean
  pending: number
}

/**
 * Live status per open project, built in one pass over the sessions. A computed
 * rather than a per-tab helper so a drag — which re-renders the strip on every
 * pointer frame — doesn't re-scan every session four times per tab per frame.
 */
const states = computed(() => {
  const map: Record<string, ProjectState> = {}
  for (const tab of tabsStore.tabs) map[tab.projectId] = { running: false, pending: 0 }
  live.sessions.forEach((s) => {
    // A worker is shown (and its permissions answered) inside its conductor's
    // session, which may be in another project — light that project's tab.
    const parentId = runsStore.runMeta.get(s.runId)?.conductor_run_id
    const owner = (parentId && runsStore.runMeta.get(parentId)?.project_id) || s.projectId
    const st = map[owner]
    if (!st) return
    if (s.status === 'running') st.running = true
    st.pending += s.permissionQueue.length
  })
  return map
})

function stateOf(e: TabEntry): ProjectState {
  return (e.type === 'project' && states.value[e.projectId]) || { running: false, pending: 0 }
}

function activityOf(e: TabEntry): ProjectState | null {
  return e.type === 'project' ? (states.value[e.projectId] ?? null) : null
}
const isBusy = (e: TabEntry) => activityRank(activityOf(e)) < 2

/** Any project tab busy (streaming or awaiting a permission)? Enables "Sort by activity". */
const anyActive = computed(() => Object.values(states.value).some((s) => activityRank(s) < 2))

function sortTabsByActivity() {
  tabsStore.reorder(sortByActivity(tabsStore.entries, activityOf))
}

// Auto-sort: a project that gets busier (a run starts, a permission is asked)
// moves its tab up. One going quiet stays put, so the strip doesn't jump back.
const ranks = computed(() => {
  const out: Record<string, number> = {}
  for (const [id, st] of Object.entries(states.value)) out[id] = activityRank(st)
  return out
})
watch(ranks, (next, prev) => {
  if (!tabsStore.autoSort) return
  if (Object.entries(next).some(([id, r]) => r < (prev?.[id] ?? 2))) sortTabsByActivity()
})

function toggleAutoSort() {
  tabsStore.setAutoSort(!tabsStore.autoSort)
  if (tabsStore.autoSort) sortTabsByActivity()
}

// Right-click menu of a tab (shell/tabMenu: the order both apps share).
function menuFor(tab: TabEntry): TabMenuEntry[] {
  return buildTabMenu(
    tab,
    {
      canPopout: true,
      projectExtras: true,
      canOpenRight: canOpenInRightHalf(tab),
      anyActive: anyActive.value,
      autoSort: tabsStore.autoSort,
      othersCount: tabsStore.entries.filter((x) => !x.pinned && tabEntryKey(x) !== tabEntryKey(tab)).length,
      rightCount: entriesRightOf(tab).length,
      idleCount: idleEntries(isBusy).length,
    },
    t,
  )
}

function onMenu(action: TabMenuAction, tab: TabEntry) {
  switch (action) {
    case 'newSession':
      return void newSession(tab)
    case 'popOut':
      return popOut(tab)
    case 'openRight':
      return void openInRightHalf(tab)
    case 'pin':
      return tabsStore.setPinned(tabEntryKey(tab), !tab.pinned)
    case 'reveal':
      return revealProject(tab)
    case 'copyPath':
      return void copyProjectPath(tab)
    case 'projectSettings':
      return openProjectSettings(tab)
    case 'sortByActivity':
      return sortTabsByActivity()
    case 'autoSort':
      return toggleAutoSort()
    case 'close':
      return closeEntry(tab)
    case 'closeOthers':
      return void closeOtherEntries(tab)
    case 'closeRight':
      return void closeEntriesRightOf(tab)
    case 'closeIdle':
      return closeIdleEntries(isBusy)
  }
}

function setColor(tab: TabEntry, color: TabColor | null) {
  tabsStore.setColor(tabEntryKey(tab), color)
}

function popOut(e: TabEntry) {
  if (e.type === 'surface') void popOutSurface(e.id)
}

// --- Project actions ------------------------------------------------------------
function projectOf(e: TabEntry) {
  return e.type === 'project' ? projectsStore.projects.find((p) => p.id === e.projectId) : undefined
}

async function newSession(e: TabEntry) {
  if (e.type !== 'project') return
  const projectId = e.projectId
  let runId: string
  try {
    runId = (await runsStore.createSessionRun(projectId)).id
  } catch (err) {
    toast.error(t('run.createSessionFailed', { error: String(err) }))
    return
  }
  await runsStore.refreshMeta(projectId).catch(() => {})
  tabsStore.open(projectId, runId)
  await router.push({ name: 'project-run-detail', params: { projectId, runId } }).catch(() => {})
}

function revealProject(e: TabEntry) {
  const path = projectOf(e)?.path
  if (path) revealItemInDir(path).catch(() => toast.error(t('misc.tabs.revealFailed')))
}

async function copyProjectPath(e: TabEntry) {
  const path = projectOf(e)?.path
  if (!path) return
  try {
    await navigator.clipboard.writeText(path)
    toast.success(t('misc.tabs.pathCopied'))
  } catch {
    toast.error(t('files.tree.toastFailedCopyPath'))
  }
}

function openProjectSettings(e: TabEntry) {
  if (e.type === 'project') void router.push({ name: 'project-settings', params: { projectId: e.projectId } }).catch(() => {})
}

/** A drag dropped a tab (strip indices). Arranging by hand ends auto-sort,
 * which would undo it on the next run. */
function onMove(from: number, to: number) {
  if (from !== to && tabsStore.autoSort) {
    tabsStore.setAutoSort(false)
    toast.info(t('misc.tabs.autoSortOff'))
  }
  tabsStore.move(from, to)
}

const splitLabel = computed(() =>
  tabsStore.isSplit ? t('surfaces.tabs.splitOff') : canSplit() ? t('surfaces.tabs.splitOn') : t('surfaces.tabs.splitNeedsSession'),
)
</script>

<template>
  <WorkspaceTabsBar
    :entries="tabsStore.entries"
    :label-of="label"
    :state-of="stateOf"
    :look-of="look"
    :colors="tabsStore.colors"
    :is-split="tabsStore.isSplit"
    :can-split="canSplit()"
    :split-label="splitLabel"
    :menu-for="menuFor"
    @select="selectEntry"
    @close="closeEntry"
    @move="onMove"
    @menu="onMenu"
    @color="setColor"
    @toggle-split="toggleSplit"
  />
</template>
