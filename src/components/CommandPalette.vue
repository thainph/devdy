<script setup lang="ts">
// Command palette of the main window. Three modes:
//  - 'all' (⌘K): open tabs, recent sessions, screens and actions;
//  - 'quick' (⌘P): open tabs, recent sessions and the files open as tabs;
//  - 'project': pick a project to start a new session in (File → New Session
//    away from a project screen); emits `new-session` with the project id.
// Opened from the title-bar search button and the View / Go menu items (whose
// accelerators are the shortcuts — see lib/appMenu). This container builds the
// items from the stores; the dialog, matching and keyboard are
// shell/CommandPaletteDialog (shared with the Remote Control web client).
import { computed, ref, watch } from 'vue'
import { entryIcon, entryLabel as tabEntryLabel } from '@/lib/tabMeta'
import { useI18n } from 'vue-i18n'
import { useRouter } from 'vue-router'
import {
  Columns2,
  ExternalLink,
  FolderOpen,
  ListTodo,
  MessageSquare,
  PanelRightClose,
  Plus,
  Settings,
  StickyNote,
  X,
} from 'lucide-vue-next'
import CommandPaletteDialog from '@/components/shell/CommandPaletteDialog.vue'
import type { PaletteGroupId, PaletteItem, PaletteMode, PaletteSessionState } from '@/components/shell/palette'
import { useWorkspaceTabsStore, tabEntryKey, type TabEntry } from '@/stores/workspaceTabs'
import { useProjectsStore } from '@/stores/projects'
import { runActivityAt, useRunsStore, type RunRecord } from '@/stores/runs'
import { useLiveRunsStore } from '@/stores/liveRuns'
import { NAV_ROUTES } from '@/lib/navigation'
import { SURFACE_META } from '@/lib/surfaceMeta'
import { IS_MAC, triggerMenuAction } from '@/lib/appMenu'
import { focusSessionWindow } from '@/lib/sessionWindow'
import {
  closeEntry,
  currentEntry,
  popOutCurrent,
  selectEntry,
  canSplit,
  toggleSplit,
} from '@/lib/tabActions'

export type { PaletteMode }

const props = defineProps<{ mode: PaletteMode | null }>()
const emit = defineEmits<{ 'update:mode': [value: PaletteMode | null]; 'new-session': [projectId: string] }>()

const { t } = useI18n()
const router = useRouter()
const tabsStore = useWorkspaceTabsStore()
const projectsStore = useProjectsStore()
const runsStore = useRunsStore()
const live = useLiveRunsStore()

type GroupId = PaletteGroupId
type SessionState = PaletteSessionState

const GROUP_ORDER: Record<PaletteMode, GroupId[]> = {
  all: ['tabs', 'sessions', 'screens', 'actions'],
  quick: ['tabs', 'sessions', 'files'],
  project: ['projects'],
}
const MAX_SESSIONS = 30
// With nothing typed, ⌘K shows a few recent sessions so the screens and
// actions below stay within reach; typing searches all MAX_SESSIONS.
const IDLE_SESSIONS = 8
const MOD = IS_MAC ? '⌘' : 'Ctrl+'

const query = ref('')

// --- Items -------------------------------------------------------------------

function projectName(projectId: string): string {
  return projectsStore.projects.find((p) => p.id === projectId)?.name ?? ''
}

function entryLabel(e: TabEntry): string {
  return tabEntryLabel(e, t, (id) => projectName(id) || t('misc.tabs.project'))
}

function tabItem(e: TabEntry, index: number, group: GroupId): PaletteItem {
  const count = tabsStore.entries.length
  const isFile = e.type === 'surface' && e.surface === 'file'
  return {
    key: `tab:${tabEntryKey(e)}`,
    group,
    label: entryLabel(e),
    detail: isFile ? e.params.path : undefined,
    icon: entryIcon(e),
    // Same numbering as ⌘1…⌘8 / ⌘9 = last (lib/tabActions.goToTabNumber).
    shortcut: index < 8 ? `${MOD}${index + 1}` : index === count - 1 ? `${MOD}9` : undefined,
    run: () => selectEntry(e),
  }
}

function runName(r: RunRecord): string {
  if (r.title?.trim()) return r.title.trim()
  if (r.run_type !== 'session' && r.ref_number != null) {
    return `${r.run_type === 'analyze_issue' ? 'Issue' : 'PR'} #${r.ref_number}`
  }
  return t('palette.untitledSession')
}

function sessionState(r: RunRecord): SessionState {
  const s = live.sessions.get(r.id)
  if (s?.permissionQueue.length) return 'pending'
  if (s ? s.status === 'running' : r.status === 'running') return 'running'
  return 'idle'
}

/** Open a run where it lives: its own pop-out if it has one, else this window. */
async function openRun(r: RunRecord) {
  if (await focusSessionWindow(r.id)) return
  live.markSeen(r.id)
  tabsStore.open(r.project_id, r.id)
  tabsStore.focusedPane = 'left'
  await router
    .push({ name: 'project-run-detail', params: { projectId: r.project_id, runId: r.id } })
    .catch(() => {})
}

const recentRuns = computed(() =>
  [...runsStore.runMeta.values()]
    .sort((a, b) => runActivityAt(b).localeCompare(runActivityAt(a)))
    .slice(0, MAX_SESSIONS),
)

function sessionItems(): PaletteItem[] {
  return recentRuns.value.map((r) => {
    const project = projectName(r.project_id)
    return {
      key: `run:${r.id}`,
      group: 'sessions',
      label: runName(r),
      detail: project,
      keywords: [project, r.worktree_branch ?? '', r.ref_title ?? ''].filter(Boolean),
      icon: MessageSquare,
      state: sessionState(r),
      run: () => openRun(r),
    }
  })
}

function screenItems(): PaletteItem[] {
  const routes: PaletteItem[] = NAV_ROUTES.map((r) => ({
    key: `go:${r.path}`,
    group: 'screens',
    label: t(r.labelKey),
    icon: r.icon,
    // Same actions as the sidebar / Go menu (bound in App.vue).
    run: () => triggerMenuAction(`go.${r.path}`),
  }))
  const lists: PaletteItem[] = (
    [
      ['todos', 'window.todoList'],
      ['notes', 'window.noteList'],
      ['slack', 'window.slackThreads'],
    ] as const
  ).map(([kind, action]) => ({
    key: `go:${kind}`,
    group: 'screens',
    label: t(SURFACE_META[kind].labelKey),
    icon: SURFACE_META[kind].icon,
    run: () => triggerMenuAction(action),
  }))
  return [...routes, ...lists]
}

function projectItems(): PaletteItem[] {
  return projectsStore.projects.map((p) => ({
    key: `project:${p.id}`,
    group: 'projects',
    label: p.name,
    detail: p.path,
    icon: FolderOpen,
    run: () => emit('new-session', p.id),
  }))
}

function actionItems(): PaletteItem[] {
  const out: PaletteItem[] = []
  out.push(
    {
      // The project screen starts it there; anywhere else this palette comes
      // back in 'project' mode to ask where (File → New Session, see App.vue).
      key: 'action:newSession',
      group: 'actions',
      label: t('palette.actions.newSession'),
      icon: Plus,
      shortcut: `${MOD}N`,
      run: () => triggerMenuAction('file.newSession'),
    },
    {
      key: 'action:newTodo',
      group: 'actions',
      label: t('palette.actions.newTodo'),
      icon: ListTodo,
      run: () => triggerMenuAction('file.newTodo'),
    },
    {
      key: 'action:newNote',
      group: 'actions',
      label: t('palette.actions.newNote'),
      icon: StickyNote,
      run: () => triggerMenuAction('file.newNote'),
    },
  )
  if (canSplit()) {
    out.push({
      key: 'action:toggleSplit',
      group: 'actions',
      label: tabsStore.isSplit ? t('palette.actions.splitOff') : t('palette.actions.splitOn'),
      icon: tabsStore.isSplit ? PanelRightClose : Columns2,
      shortcut: `${MOD}\\`,
      run: toggleSplit,
    })
  }
  const cur = currentEntry()
  if (cur?.type === 'surface') {
    out.push({
      key: 'action:popOut',
      group: 'actions',
      label: t('palette.actions.popOut', { name: entryLabel(cur) }),
      icon: ExternalLink,
      run: popOutCurrent,
    })
  }
  if (cur) {
    out.push({
      key: 'action:closeTab',
      group: 'actions',
      label: t('palette.actions.closeTab', { name: entryLabel(cur) }),
      icon: X,
      shortcut: IS_MAC ? '⇧⌘W' : 'Ctrl+Shift+W',
      run: () => closeEntry(cur),
    })
  }
  out.push({
    key: 'action:windowSettings',
    group: 'actions',
    label: t('palette.actions.windowSettings'),
    icon: Settings,
    run: () => router.push({ path: '/settings', query: { section: 'general' } }).catch(() => {}),
  })
  return out
}

const items = computed<PaletteItem[]>(() => {
  const mode = props.mode
  if (!mode) return []
  if (mode === 'project') return projectItems()
  const tabs: PaletteItem[] = []
  const files: PaletteItem[] = []
  tabsStore.entries.forEach((e, i) => {
    // ⌘P lists the files on their own; ⌘K keeps them with the other tabs.
    if (mode === 'quick' && e.type === 'surface' && e.surface === 'file') files.push(tabItem(e, i, 'files'))
    else tabs.push(tabItem(e, i, 'tabs'))
  })
  let sessions = sessionItems()
  if (mode === 'all' && !query.value.trim()) sessions = sessions.slice(0, IDLE_SESSIONS)
  return mode === 'quick'
    ? [...tabs, ...sessions, ...files]
    : [...tabs, ...sessions, ...screenItems(), ...actionItems()]
})

// --- Loading sessions ----------------------------------------------------------
// `runMeta` only holds the projects this window has opened; fill it for every
// project (one local `list_runs` each) when the palette opens, at most every 30s.
const loadingSessions = ref(false)
let loadedAt = 0

async function loadSessions() {
  if (loadingSessions.value || Date.now() - loadedAt < 30_000) return
  loadingSessions.value = true
  try {
    if (projectsStore.projects.length === 0) await projectsStore.fetchProjects().catch(() => {})
    await Promise.allSettled(projectsStore.projects.map((p) => runsStore.refreshMeta(p.id)))
    loadedAt = Date.now()
  } finally {
    loadingSessions.value = false
  }
}

// --- Open ------------------------------------------------------------------------

watch(
  () => props.mode,
  (mode) => {
    if (!mode) return
    if (mode === 'project') {
      if (projectsStore.projects.length === 0) void projectsStore.fetchProjects().catch(() => {})
    } else {
      void loadSessions()
    }
  },
)
</script>

<template>
  <CommandPaletteDialog
    v-model:query="query"
    :mode="mode"
    :items="items"
    :group-order="GROUP_ORDER"
    :loading="loadingSessions"
    @update:mode="emit('update:mode', $event)"
  />
</template>
