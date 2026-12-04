<script setup lang="ts">
/**
 * The desktop layout's command palette (⌘K everything / ⌘P quick open / the
 * project picker of "New session"), on the desktop app's dialog
 * (shell/CommandPaletteDialog). Items come from the session: the open tabs,
 * recent sessions (the run list), the files of the session on screen
 * (`list_project_files`, a capped list), the screens of the sidebar, the
 * actions the web can do, and the projects.
 */
import { computed, onBeforeUnmount, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Columns2, FileText, FolderOpen, Info, ListTodo, MessageSquare, PanelRightClose, Plus, Settings, StickyNote, X } from 'lucide-vue-next'
import CommandPaletteDialog from '@/components/shell/CommandPaletteDialog.vue'
import type { PaletteGroupId, PaletteItem, PaletteMode } from '@/components/shell/palette'
import { keyLabel, type ShortcutKey } from '@/lib/shortcuts'
import { entryIcon, entryLabel } from '@/lib/tabMeta'
import { isRunning, listedRunTitle } from '@/lib/remoteDashboard'
import { parseHostTime } from '@/lib/remoteInbox'
import { useWorkspaceTabsStore } from '@/stores/workspaceTabs'
import { listProjectFilesCmd } from '../protocol'
import { useControllerSession } from '../session'
import { isMacPlatform } from './keymap'
import type { ShellScreen } from './shellNav'
import { useSurfaceRouter } from './surfaceRouter'
import { openWebItemCreate } from './itemCreate'

const props = defineProps<{
  mode: PaletteMode | null
  /** The sidebar's screens (C/desktop/shellNav). */
  screens: ShellScreen[]
}>()
const emit = defineEmits<{
  'update:mode': [value: PaletteMode | null]
  /** Start a session in this project. */
  'new-session': [projectId: string]
}>()

const { t } = useI18n()
const session = useControllerSession()
const router = useSurfaceRouter()
const tabs = useWorkspaceTabsStore()
const { runStore } = session

const GROUP_ORDER: Record<PaletteMode, PaletteGroupId[]> = {
  all: ['tabs', 'sessions', 'files', 'screens', 'actions', 'projects'],
  quick: ['tabs', 'sessions', 'files'],
  project: ['projects'],
}
const MAX_SESSIONS = 30
// With nothing typed, ⌘K shows a few recent sessions so the screens and
// actions below stay within reach; typing searches all MAX_SESSIONS.
const IDLE_SESSIONS = 8
const MAX_FILES = 200

const mac = isMacPlatform()
const keys = (...k: ShortcutKey[]) => k.map((x) => keyLabel(x, mac)).join(mac ? '' : '+')

const query = ref('')

const projectName = (id: string) => runStore.state.projectList.find((p) => p.id === id)?.name ?? ''

/** The session on screen (the focused half's when it is one), for its files. */
const screenRun = computed(() => {
  const l = router.left.value
  if (l.kind === 'project' && l.runId) return { runId: l.runId, projectId: l.projectId }
  return null
})

function tabItems(): PaletteItem[] {
  const count = tabs.entries.length
  return tabs.entries.map((e, i) => ({
    key: `tab:${i}`,
    group: 'tabs',
    label: entryLabel(e, t, (id) => projectName(id) || t('misc.tabs.project')),
    icon: entryIcon(e),
    // Same numbering as ⌥1…⌥8 / ⌥9 = last.
    shortcut: i < 8 ? keys('Alt', String(i + 1)) : i === count - 1 ? keys('Alt', '9') : undefined,
    run: () => router.selectEntry(e),
  }))
}

function sessionItems(): PaletteItem[] {
  const at = (r: { updated_at?: string | null; created_at: string }) =>
    parseHostTime(r.updated_at) ?? parseHostTime(r.created_at) ?? 0
  const runs = [...runStore.state.runList].sort((a, b) => at(b) - at(a)).slice(0, MAX_SESSIONS)
  return runs.map((r) => ({
    key: `run:${r.id}`,
    group: 'sessions',
    label: listedRunTitle(r) ?? t('palette.untitledSession'),
    detail: r.project_name,
    keywords: [r.project_name, r.worktree_branch ?? ''].filter(Boolean),
    icon: MessageSquare,
    state: runStore.state.pendingQueues[r.id]?.length ? 'pending' : isRunning(r) ? 'running' : 'idle',
    run: () => router.openSession(r.id, r.project_id),
  }))
}

/** The last file list the Host sent, with the run it lists (another screen may
 * have asked for another run's). */
const fileList = ref<{ runId: string; files: string[] } | null>(null)
const offFiles = session.onFrame('project_file_list', (p) => {
  fileList.value = { runId: p.run_id, files: p.files }
})
onBeforeUnmount(offFiles)

function fileItems(): PaletteItem[] {
  const run = screenRun.value
  const project = run && runStore.state.projectList.find((p) => p.id === run.projectId)
  // Only the session on screen's own list: never another project's files.
  if (!project || fileList.value?.runId !== run.runId) return []
  return fileList.value.files.slice(0, MAX_FILES).map((path) => ({
    key: `file:${path}`,
    group: 'files',
    label: path.split('/').pop() || path,
    detail: path,
    icon: FileText,
    // Keyed by the run (whose project the Host reads from), never by the Host's
    // absolute project path: that would end up in the URL and browser history.
    run: () => router.openSurface('file', { runId: run.runId, path }),
  }))
}

function screenItems(): PaletteItem[] {
  return props.screens.map((s) => ({
    key: `go:${s.key}`,
    group: 'screens',
    label: s.label,
    icon: s.icon,
    run: s.open,
  }))
}

function actionItems(): PaletteItem[] {
  const out: PaletteItem[] = [
    {
      key: 'action:newSession',
      group: 'actions',
      label: t('palette.actions.newSession'),
      icon: Plus,
      shortcut: keys('Alt', 'N'),
      run: () => newSession(),
    },
    {
      key: 'action:newTodo',
      group: 'actions',
      label: t('palette.actions.newTodo'),
      icon: ListTodo,
      shortcut: keys('Mod', 'Alt', 'N'),
      run: () => openWebItemCreate(router, 'todo'),
    },
    {
      key: 'action:newNote',
      group: 'actions',
      label: t('palette.actions.newNote'),
      icon: StickyNote,
      run: () => openWebItemCreate(router, 'note'),
    },
  ]
  if (router.canSplit.value) {
    out.push({
      key: 'action:toggleSplit',
      group: 'actions',
      label: router.isSplit.value ? t('palette.actions.splitOff') : t('palette.actions.splitOn'),
      icon: router.isSplit.value ? PanelRightClose : Columns2,
      shortcut: keys('Mod', '\\'),
      run: router.toggleSplit,
    })
  }
  const cur = router.currentEntry()
  if (cur) {
    out.push({
      key: 'action:closeTab',
      group: 'actions',
      label: t('palette.actions.closeTab', { name: entryLabel(cur, t, (id) => projectName(id) || t('misc.tabs.project')) }),
      icon: X,
      shortcut: keys('Alt', 'Shift', 'W'),
      run: () => router.closeEntry(cur),
    })
  }
  out.push(
    {
      key: 'action:settings',
      group: 'actions',
      label: t('nav.settings'),
      icon: Settings,
      shortcut: keys('Alt', ','),
      run: () => router.openSurface('settings'),
    },
    {
      key: 'action:shortcuts',
      group: 'actions',
      label: t('about.shortcuts.title'),
      icon: Info,
      shortcut: keys('Mod', '/'),
      run: () => router.openSurface('about'),
    },
  )
  return out
}

function projectItems(picking: boolean): PaletteItem[] {
  return runStore.state.projectList.map((p) => ({
    key: `project:${p.id}`,
    group: 'projects',
    label: p.name,
    detail: p.path,
    icon: FolderOpen,
    run: () => (picking ? emit('new-session', p.id) : router.open({ kind: 'project', projectId: p.id, runId: null })),
  }))
}

/** ⌥N / "New session": in the project on screen, else ask which one. */
function newSession(): void {
  const l = router.left.value
  if (l.kind === 'project') emit('new-session', l.projectId)
  else emit('update:mode', 'project')
}

const items = computed<PaletteItem[]>(() => {
  const mode = props.mode
  if (!mode) return []
  if (mode === 'project') return projectItems(true)
  let sessions = sessionItems()
  if (mode === 'all' && !query.value.trim()) sessions = sessions.slice(0, IDLE_SESSIONS)
  const files = fileItems()
  return mode === 'quick'
    ? [...tabItems(), ...sessions, ...files]
    : [...tabItems(), ...sessions, ...files, ...screenItems(), ...actionItems(), ...projectItems(false)]
})

// The files of the session on screen: asked for when the palette opens — and
// again once the Host (re)accepts the session, as one asked for before that
// went nowhere.
watch(
  () => [props.mode, session.conn.value?.state.authEpoch.value ?? 0] as const,
  ([mode]) => {
    const run = screenRun.value
    if (mode && mode !== 'project' && run) session.send(listProjectFilesCmd(run.runId))
  },
)

defineExpose({ newSession })
</script>

<template>
  <CommandPaletteDialog
    v-model:query="query"
    :mode="mode"
    :items="items"
    :group-order="GROUP_ORDER"
    @update:mode="emit('update:mode', $event)"
  />
</template>
