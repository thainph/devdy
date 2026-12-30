<script setup lang="ts">
/**
 * Devdy Remote Controller — root app. A standalone, Tauri-free web client that
 * drives the paired Host over the relay. Flow:
 *   1. A valid stored token → auto-reattach (skip entry) → the run it was on.
 *   2. Otherwise: LinkEntryView → connect + wait for the Host OTP gate →
 *      OtpEntryView → on success (session_token) → the link's run.
 *
 * Once paired, the device can drive EVERY run on the Host (SRS BR-005 v1.1).
 * Behind the session screen sits one sideways-scrolling tab bar — Inbox (quota,
 * running sessions with those asking for the user first, unread results) ·
 * Project (the projects, each opening its Sessions or its Setting) · PR ·
 * Mentions · Todo · Notes · Slack · Radar · Processes · Setting (Focus, this
 * device, the connection). A fresh link pairing lands on the link's run;
 * re-opening the app lands on the Inbox. A run opened from outside the tabs
 * (pairing, a notification) goes back to its project's Sessions.
 */
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useMarkdown } from '@/lib/markdown'
import { remoteContextModel } from '@/lib/remoteContextModel'
import { ComposerPrewarm } from '@/lib/composerPrewarm'
import LinkEntryView from './components/LinkEntryView.vue'
import OtpEntryView from './components/OtpEntryView.vue'
import SessionView from './components/SessionView.vue'
import RunBrowserView from './components/RunBrowserView.vue'
import HomeDashboardView from './components/HomeDashboardView.vue'
import TodoView from './components/TodoView.vue'
import TodoEditorView from './components/TodoEditorView.vue'
import TodoDetailView from './components/TodoDetailView.vue'
import FocusSettingsView from './components/FocusSettingsView.vue'
import PrInboxView from './components/PrInboxView.vue'
import MentionsView from './components/MentionsView.vue'
import SlackThreadsView from './components/SlackThreadsView.vue'
import SlackThreadView from './components/SlackThreadView.vue'
import SlackAddThreadSheet from './components/SlackAddThreadSheet.vue'
import NoteListView from './components/NoteListView.vue'
import RadarView from './components/RadarView.vue'
import NoteEditorView from './components/NoteEditorView.vue'
import NoteDetailView from './components/NoteDetailView.vue'
import ProjectTogglesView from './components/ProjectTogglesView.vue'
import ProjectListView from './components/ProjectListView.vue'
import ProjectSettingsMenuView from './components/ProjectSettingsMenuView.vue'
import ControllerHeader from './components/ControllerHeader.vue'
import QuotaCompactCard from './components/QuotaCompactCard.vue'
import QuotaSheet from './components/QuotaSheet.vue'
import { SHEET_NAV_KEY } from './sheetNav'
import { QUOTA_KEY } from './quotaContext'
import { CAPTURE_KEY } from './captureContext'
import { createCaptureSource } from './desktop/sources/capture'
import HeaderButton from './components/HeaderButton.vue'
import SettingsMenuView from './components/SettingsMenuView.vue'
import PushSettingsView from './components/PushSettingsView.vue'
import ThemeSettingsView from './components/ThemeSettingsView.vue'
import LanguageSettingsView from './components/LanguageSettingsView.vue'
import DeviceSyncSettingsView from './components/DeviceSyncSettingsView.vue'
import { ChevronLeft, Plus, RefreshCw } from 'lucide-vue-next'
import { toggleGroupTitle, type SettingsPage, type ToggleGroup } from './settingsMenu'
import ProjectPickerSheet from './components/ProjectPickerSheet.vue'
import { rememberProject } from '@/lib/controllerProjectScope'
import { CONDUCTOR_STRIP_KEY } from './conductorStore'
import { FILE_STORE_KEY } from './fileStore'
import BottomTabBar, { type ControllerTab } from './components/BottomTabBar.vue'
import GlobalToast from './components/GlobalToast.vue'
import WebInterruptedRuns from './components/WebInterruptedRuns.vue'
import ProcessesView from './components/ProcessesView.vue'
import {
  createNavDriver,
  driverBack,
  driverLanded,
  driverPush,
  emptyNav,
  openLayerBelowTop,
  popClosed,
  popNav,
  pushNav,
  sheetHandleOf,
  sheetLayer,
  topNav,
  type NavActions,
  type NavLayer,
} from '@/lib/controllerNavHistory'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { aggregatePending, isUnread, pendingCount } from '@/lib/remoteInbox'
import { parentConductor, workerLabel } from '@/lib/remoteConductor'
import type { ComposerTurn } from './components/SessionComposer.vue'
import type { AuthState, ConnStatus } from './connection'
import { CONNECTION_KEY } from './connectionContext'
import { useControllerSession } from './session'
import {
  cancelRunCmd,
  cleanupLeftoversCmd,
  handoffRunCmd,
  hostHas,
  killPidCmd,
  killProcessCmd,
  listProcessesCmd,
  listProjectFilesCmd,
  listSavedPromptsCmd,
  radarListCmd,
  todoAddCmd,
  requestHistoryCmd,
  runDeleteCmd,
  runMarkUnreadCmd,
  runRenameCmd,
  runRerunCmd,
  runSetPinnedCmd,
  newSessionCmd,
  respondPermissionCmd,
  runSeenCmd,
  sendTurnCmd,
  prewarmRunCmd,
  releasePrewarmCmd,
  setRunMetaCmd,
  setRunModelPinCmd,
  setRunEngineCmd,
  type CmdPayload,
  FEATURE_MENTIONS,
  FEATURE_SETTINGS_DRIVEN_RUNS,
  FEATURE_PRE_START_ENGINE,
  FEATURE_SLACK,
  type NoteSummary,
  type QuestionAnswers,
  type RadarSnapshotWire,
  type RemoteDecision,
  type RemoteProcEntry,
  type TodoInfo,
} from './protocol'
import { localYmd } from '@/lib/todoDue'
import { listedRunTitle, prNeedsReview } from '@/lib/remoteDashboard'
import { mentionsToReply } from '@/lib/remoteMentions'
import { isBotPr } from '@/lib/remoteProjectGroups'
import type { PrInboxTab } from '@/lib/myPrs'
import { procErrorKind } from '@/lib/remoteProcs'
import { TODO_FILTERS, splitTodoText, type TodoFilter } from '@/lib/remoteTodos'
import type { PendingDone } from '@/lib/remoteTodoUndo'
import { useStoredChoice } from './composables/useStoredChoice'

const { t } = useI18n()
const { renderText, loadMarkdown } = useMarkdown()

// The connection, its stores and the pairing flow live in the session
// (`./session`), shared with the desktop-browser layout; this screen keeps only
// what the phone shows.
const session = useControllerSession()
const store = session.runStore
const conn = session.conn

// Todo / Note / project-switch screens (FEATURE_DATA).
const data = session.dataStore
// Web Push (host feature `push`): this phone's notification switch.
const push = session.pushStore
// PR tab (host feature `pr`): the desktop PR Inbox and its review actions.
const prs = session.prStore
// My PRs tab (host feature `my_prs`): the user's own open PRs.
const myPrs = session.myPrStore
// A conductor's workers (host feature `conductor_workers`).
const conductors = session.conductorStore
// B3: the session's file viewer / changed files (read by SessionView via inject).
const files = session.fileStore
provide(FILE_STORE_KEY, files)
// P17: quota for the pills, the first tab's card and the one quota sheet.
const quota = session.quotaCtx
const offQuotaEngine = session.setQuotaEngine(() => (store.state.activeRunId ? store.state.runMeta.engine || null : null))
provide(QUOTA_KEY, quota)
// GitHub Mentions tab (host feature `mentions`).
const mentions = session.mentionsStore
// Slack Threads tab (host feature `slack_threads`).
const slack = session.slackStore
const noteEditorOpen = ref(false)
// A note's read-only detail (P22), under its editor.
const noteDetailOpen = ref(false)
// The todo editor: closed (null), a new todo (`todo: null`) or an existing one.
const todoEditor = ref<{ todo: TodoInfo | null; today: string } | null>(null)
// The read-only todo detail (P21), by id so it follows the fresh list.
const todoDetailId = ref<string | null>(null)
const todoDetail = computed(() =>
  todoDetailId.value ? data.state.todos?.find((x) => x.id === todoDetailId.value) ?? null : null,
)
// "Mark done" on the detail, handed to the list's undo toast.
const todoTick = ref<PendingDone | null>(null)
// ── projects picked for something new ───────────────────────────────────────
// The lists show every project at once (grouped by project); a new todo, note
// or Slack thread asks for its project first. The recently used projects lead
// the picker, kept on this device (`@/lib/controllerProjectScope`).
const RECENT_KEY = 'devdy.controller.recentProjects'
function readStored(key: string): unknown {
  try {
    const raw = localStorage.getItem(key)
    return raw ? JSON.parse(raw) : null
  } catch {
    return null
  }
}
function writeStored(key: string, value: unknown): void {
  try {
    localStorage.setItem(key, JSON.stringify(value))
  } catch {
    // Storage unavailable: the recent projects last for this visit only.
  }
}
const recentProjects = ref<string[]>(
  ((v) => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []))(readStored(RECENT_KEY)),
)
function rememberRecent(id: string | null): void {
  if (!id) return
  recentProjects.value = rememberProject(recentProjects.value, id)
  writeStored(RECENT_KEY, recentProjects.value)
}

// Todo / Notes / Slack "+": the project ("No project" allowed), then its editor.
type CreateKind = 'todo' | 'note' | 'slack'
const createFor = ref<CreateKind | null>(null)
/** The project the new todo / note / thread goes into (null: none). */
const createProjectId = ref<string | null>(null)
const createProjectName = computed(
  () => store.state.projectList.find((p) => p.id === createProjectId.value)?.name ?? null,
)

function openCreatePicker(kind: CreateKind): void {
  createFor.value = kind
  navPush('project-picker')
}

function onPickCreateProject(id: string | null): void {
  const kind = createFor.value
  createFor.value = null
  createProjectId.value = id
  rememberRecent(id)
  // After the picker's history entry is consumed (a watcher, this tick).
  void nextTick(() => {
    if (kind === 'todo') openTodoEditor(null)
    else if (kind === 'note') openNoteEditor(true)
    else if (kind === 'slack') {
      slack.clearError()
      slackAddOpen.value = true
    }
  })
}

// The Inbox's "+": pick the project, then the usual new-session draft.
const newSessionPickerOpen = ref(false)

function openNewSessionPicker(): void {
  newSessionPickerOpen.value = true
  navPush('project-picker')
}

function onPickNewSessionProject(id: string | null): void {
  newSessionPickerOpen.value = false
  rememberRecent(id)
  if (id) startNewSession(id)
}

// The Todo tab's search and filter, kept across the detail and the editor (the
// filter on this device too).
const todoFilter = useStoredChoice<TodoFilter>('devdy.controller.todoFilter', TODO_FILTERS, 'today')
const todoQuery = ref('')
const toggleProjectId = ref<string | null>(null)
const dataBusy = computed(() => data.state.pending > 0)

// What the Host supports (`session_token.host_features`). An older Host sends
// none: hide what it would only refuse rather than let it fail on use.
const hostFeatures = computed(() => conn.value?.state.hostFeatures.value ?? null)
const hasData = computed(() => hostHas(hostFeatures.value, 'data'))
const hasRemember = computed(() => hostHas(hostFeatures.value, 'remember'))
const hasPush = computed(() => hostHas(hostFeatures.value, 'push'))
// The Host has the working hours & reminders settings (Setting → Focus).
const hasFocus = computed(() => hostHas(hostFeatures.value, 'focus'))
/** Setting → Sync from another device (the Host pulls from another online Devdy). */
const hasDeviceSync = computed(() => hostHas(hostFeatures.value, 'device_sync') && hasData.value)
// The Host serves the PR inbox (the PR tab).
const hasPr = computed(() => hostHas(hostFeatures.value, 'pr'))
// The PR tab's "My PRs" list.
const hasMyPrs = computed(() => hostHas(hostFeatures.value, 'my_prs'))
// B4: rename / pin / mark unread / rerun / delete a run.
const hasRunActions = computed(() => hostHas(hostFeatures.value, 'run_actions'))
// The Host keeps runs' read state (`seen_at`, `run_seen`): the Inbox's dots.
const hasSeen = computed(() => hostHas(hostFeatures.value, 'seen'))
const hasConductorWorkers = computed(() => hostHas(hostFeatures.value, 'conductor_workers'))
// The Host forwards liveness attention notices (watchdog warnings).
const hasAttention = computed(() => hostHas(hostFeatures.value, 'attention'))
// The Host supports cross-engine handoff (handoff_run).
const hasHandoff = computed(() => hostHas(hostFeatures.value, 'handoff'))
// The Host serves Delivery Radar snapshots (radar_list).
const hasRadar = computed(() => hostHas(hostFeatures.value, 'radar'))
// The Host serves GitHub Mentions.
const hasMentions = computed(() => hostHas(hostFeatures.value, FEATURE_MENTIONS as 'mentions'))
// The Host serves Slack Threads.
const hasSlack = computed(() => hostHas(hostFeatures.value, FEATURE_SLACK as 'slack_threads'))
// The Host exposes the Background Processes list (C5).
const hasProcesses = computed(() => hostHas(hostFeatures.value, 'processes'))
// The Host stops single pids and cleans up leftovers (P25).
const hasProcessesV2 = computed(() => hostHas(hostFeatures.value, 'processes_v2'))
// The Host renames, re-files, re-translates, adds and starts sessions from Slack threads (P23).
const hasSlackActions = computed(() => hostHas(hostFeatures.value, 'slack_actions'))
// The Host takes Discord links on the Slack tab (read-only threads).
const hasDiscordThreads = computed(() => hostHas(hostFeatures.value, 'discord_threads'))
// The Host translates a single thread (auto-translation may be off).
const hasSlackAccounts = computed(() => hostHas(hostFeatures.value, 'slack_accounts'))
// Inbox, Project and Setting always show (Setting also holds this phone's look,
// notifications and Disconnect).
const DATA_TABS: ControllerTab[] = ['todo', 'note']
// Tabs the Host cannot serve leave the tab bar; landing on one goes back to the
// Inbox. Unknown until the token arrives: show the long-standing data tabs
// rather than flicker.
const hiddenTabs = computed<ControllerTab[]>(() => {
  // A tab that is new to the Host stays hidden until it says it has it.
  const hidden: ControllerTab[] = []
  if (!hasPr.value) hidden.push('pr')
  if (!hasMentions.value) hidden.push('mentions')
  if (hostFeatures.value !== null && !hasData.value) hidden.push(...DATA_TABS)
  if (!hasSlack.value) hidden.push('slack')
  if (!hasRadar.value) hidden.push('radar')
  if (!hasProcesses.value) hidden.push('processes')
  return hidden
})
watch(hiddenTabs, (hidden) => {
  if (hidden.includes(tab.value)) tab.value = 'inbox'
})

/** A list row's read-only detail (the note is fetched in full). */
function openNoteDetail(note: NoteSummary): void {
  data.clearError()
  data.loadNote(note.id)
  noteDetailOpen.value = true
  navPush('note-detail')
}
function closeNoteDetail(): void {
  noteDetailOpen.value = false
  if (!noteEditorOpen.value) data.closeNote()
}
/** The editor: on the note the detail shows, or (new) on a blank one. */
function openNoteEditor(isNew: boolean): void {
  data.clearError()
  if (isNew) data.closeNote()
  noteEditorOpen.value = true
  navPush('note-editor')
}
/** Saved: back to the detail; a new note gets its detail in the editor's place. */
function onNoteSaved(isNew: boolean): void {
  noteEditorOpen.value = false
  if (!isNew || !data.state.noteId) return
  noteDetailOpen.value = true
  // After the editor's history entry is consumed (a watcher, this tick).
  void nextTick(() => navPush('note-detail'))
}
/** Deleted from the detail or the editor: back to the list. */
function onNoteDeleted(): void {
  noteEditorOpen.value = false
  closeNoteDetail()
}
/** The editor on a todo (or a new one). */
function openTodoEditor(todo: TodoInfo | null): void {
  data.clearError()
  todoEditor.value = { todo, today: localYmd() }
  navPush('todo-editor')
}
function loadTodoTab(): void {
  data.loadTodos()
}
function closeTodoEditor(): void {
  todoEditor.value = null
}
/** A todo's read-only detail, over the Todo list. */
function openTodoDetail(todo: TodoInfo): void {
  data.clearError()
  todoDetailId.value = todo.id
  navPush('todo-detail')
}
function closeTodoDetail(): void {
  todoDetailId.value = null
}
/** The detail's Mark done: back to the list, which ticks it (undoable). */
function onTodoDetailDone(): void {
  const todo = todoDetail.value
  if (!todo) return
  todoTick.value = { id: todo.id, title: splitTodoText(todo.text).title }
  closeTodoDetail()
}
// Deleted (here, in the editor or elsewhere): the detail has nothing to show.
watch(
  () => [todoDetailId.value, data.state.todos] as const,
  ([id, todos]) => {
    if (id && todos && !todos.some((x) => x.id === id)) closeTodoDetail()
  },
)
function closeNoteEditor(): void {
  noteEditorOpen.value = false
  if (!noteDetailOpen.value) data.closeNote()
}
function selectToggleProject(projectId: string): void {
  toggleProjectId.value = projectId
  data.loadToggles(projectId)
}

/** The app phase drives which screen shows. `session` covers both the run
 * browser and an open run — `store.state.activeRunId` decides between them. */
const phase = session.state.phase

const link = session.state.link

// Bottom tab while no session is open. The Inbox is the home screen.
const tab = ref<ControllerTab>('inbox')
// Whether the first authentication opens the link's run (`session.landOnLinkRun`):
// true for a link just scanned (that run is what the QR was for); false when
// re-opening the app on a stored token, which should land on the Inbox instead.

// ── Project tab: the list, then one project's Sessions or Setting ───────────
// `section`: a Setting screen open over that project's Setting menu. Each level
// has its own Back layer; a tab switch (or tapping Project again) pops to the list.
interface ProjectNav {
  id: string
  view: 'sessions' | 'settings'
  section: ToggleGroup | null
}
const projectNav = ref<ProjectNav | null>(null)

function openProjectPage(id: string, view: ProjectNav['view'], pushLayer = true): void {
  data.clearError()
  projectNav.value = { id, view, section: null }
  if (pushLayer) navPush('project-page')
}
function openProjectSection(section: ToggleGroup): void {
  if (!projectNav.value) return
  data.clearError()
  projectNav.value = { ...projectNav.value, section }
  navPush('project-section')
}
/** The header's Back: one level up (a section to its menu, a project to the list). */
function projectBack(): void {
  const nav = projectNav.value
  if (!nav) return
  projectNav.value = nav.section ? { ...nav, section: null } : null
}

// A run opened from outside the tabs (pairing, a notification, a reload on it)
// goes back to its project's Sessions; while the run list has not named its
// project yet, to the project list until it does.
let awaitRunProject: string | null = null
function runProjectId(id: string): string | null {
  return store.state.runList.find((r) => r.id === id)?.project_id ?? null
}
function showUnderProject(id: string, pushLayer: boolean): void {
  if (tab.value !== 'project') onTab('project')
  const pid = runProjectId(id)
  awaitRunProject = pid ? null : id
  if (!pid) return
  const had = projectNav.value !== null
  projectNav.value = { id: pid, view: 'sessions', section: null }
  if (!had && pushLayer) navPush('project-page')
}
watch(
  () => store.state.runList,
  () => {
    const id = awaitRunProject
    if (!id) return
    const pid = runProjectId(id)
    if (!pid) return
    awaitRunProject = null
    // Still on that run (or back from it) without having browsed elsewhere.
    if (tab.value === 'project' && !projectNav.value) openProjectPage(pid, 'sessions', false)
  },
)

/** The project the Project tab's screen is on: its name for the header. */
const navProjectName = computed(() => {
  const id = projectNav.value?.id
  if (!id) return ''
  return (
    store.state.projectList.find((p) => p.id === id)?.name ??
    store.state.runList.find((r) => r.project_id === id)?.project_name ??
    ''
  )
})
const onProjectPage = computed(() => tab.value === 'project' && projectNav.value !== null)
const projectPageTitle = computed(() => {
  const nav = projectNav.value
  if (!nav) return ''
  if (nav.section) return t(toggleGroupTitle(nav.section))
  return t(nav.view === 'sessions' ? 'controller.projects.sessions' : 'controller.projects.settings')
})

// ── Other bottom sheets: each open ControllerSheet gets its own Back layer ────
const openSheets = ref<{ handle: number; close: () => void }[]>([])
let nextSheetHandle = 0
provide(SHEET_NAV_KEY, {
  opened(close) {
    const handle = ++nextSheetHandle
    openSheets.value.push({ handle, close })
    navPush(sheetLayer(handle))
    return handle
  },
  closed(handle) {
    openSheets.value = openSheets.value.filter((s) => s.handle !== handle)
  },
})
const sheetOpen = (handle: number): boolean => openSheets.value.some((s) => s.handle === handle)

/** Back on a sheet's entry: close that sheet. One its owner keeps open (a
 * confirmation that is busy) puts its entry back once the close has run. */
function sheetBack(handle: number): void {
  const sheet = openSheets.value.find((s) => s.handle === handle)
  if (!sheet) return
  sheet.close()
  void nextTick(() => {
    if (sheetOpen(handle)) navPush(sheetLayer(handle))
  })
}

// ── Browser-back navigation (A5) ────────────────────────────────────────────
const navState = ref(emptyNav())

// Our own history traversals, one at a time; pushes wait for them to land.
const navDriver = createNavDriver()

function applyNav(actions: NavActions): void {
  for (const layer of actions.push ?? []) history.pushState({ navLayer: layer }, '')
  if (actions.go) history.go(actions.go)
}

function navPush(layer: NavLayer): void {
  navState.value = pushNav(navState.value, layer)
  applyNav(driverPush(navDriver, layer))
}

function onPopState(): void {
  // Our own traversal (consuming entries of layers closed on screen) landed:
  // it must not close anything else.
  if (navDriver.inFlight) {
    applyNav(driverLanded(navDriver))
    return
  }
  const { state, layer } = popNav(navState.value)
  navState.value = state
  if (!layer) return
  const sheet = sheetHandleOf(layer)
  if (sheet !== null) return sheetBack(sheet)
  switch (layer) {
    case 'run':
      // A worker goes back to its conductor (B1), anything else (a new
      // session's draft too) to the tab it was opened from.
      if (runId.value || draftProjectId.value) onSessionBack(false)
      break
    case 'note-editor':
      editorBack(noteEditorRef.value, layer, closeNoteEditor, () => noteEditorOpen.value)
      break
    case 'note-detail':
      closeNoteDetail()
      break
    case 'todo-editor':
      editorBack(todoEditorRef.value, layer, closeTodoEditor, () => todoEditor.value !== null)
      break
    case 'todo-detail':
      closeTodoDetail()
      break
    case 'settings-page':
      if (settingsPage.value === 'focus')
        editorBack(focusSettingsRef.value, layer, closeSettingsPage, () => settingsPage.value !== null)
      else closeSettingsPage()
      break
    case 'project-section':
      if (projectNav.value) projectNav.value = { ...projectNav.value, section: null }
      break
    case 'project-page':
      projectNav.value = null
      break
    case 'project-picker':
      createFor.value = null
      newSessionPickerOpen.value = false
      break
    case 'changed-files':
      files.state.changesOpen = false
      break
    case 'file-viewer':
      files.closeViewer()
      break
    case 'slack-thread':
      slack.back()
      break
  }
}

// The open editor, so Back can run its unsaved-changes check.
type EditorHandle = { requestBack: () => void }
const noteEditorRef = ref<EditorHandle | null>(null)
const todoEditorRef = ref<EditorHandle | null>(null)
const focusSettingsRef = ref<EditorHandle | null>(null)
function closeSettingsPage(): void {
  settingsPage.value = null
}

/** Browser / swipe Back on an editor: its own Back (which asks before dropping
 * unsaved edits). Staying on it puts its history entry back for the next Back. */
function editorBack(editor: EditorHandle | null, layer: NavLayer, close: () => void, open: () => boolean): void {
  if (!editor) return close()
  editor.requestBack()
  if (open()) navPush(layer)
}

/** Whether `layer` is still on screen (a stale one only has a dead history entry). */
function navLayerOpen(layer: NavLayer): boolean {
  const sheet = sheetHandleOf(layer)
  if (sheet !== null) return sheetOpen(sheet)
  switch (layer) {
    case 'run':
      return !!runId.value || !!draftProjectId.value
    case 'note-editor':
      return noteEditorOpen.value
    case 'note-detail':
      return noteDetailOpen.value
    case 'todo-editor':
      return todoEditor.value !== null
    case 'todo-detail':
      return todoDetailId.value !== null
    case 'settings-page':
      return settingsPage.value !== null
    case 'project-page':
      return projectNav.value !== null
    case 'project-section':
      return !!projectNav.value?.section
    case 'project-picker':
      return createFor.value !== null || newSessionPickerOpen.value
    case 'changed-files':
      return files.state.changesOpen
    case 'file-viewer':
      return files.state.viewer !== null
    case 'slack-thread':
      return slackThreadOpen.value
    default:
      return false
  }
}

// A layer closed on screen (button, tab switch, delete, Inbox jump…) rather
// than by Back: consume its history entry so the next Back is never dead.
watch(
  () => navState.value.stack.map((l) => navLayerOpen(l)).join(),
  () => {
    const { state, popped } = popClosed(navState.value, navLayerOpen)
    if (!popped) return
    navState.value = state
    applyNav(driverBack(navDriver, popped))
  },
)

// A Slack thread opened from the Slack tab's list is full screen: Back
// returns to the list. Only while that tab shows it (a tab switch closes it).
const slackThreadOpen = computed(() => tab.value === 'slack' && slack.state.detailId !== null)
watch(slackThreadOpen, (open) => {
  if (open) navPush('slack-thread')
})

// B3's file sheets are opened from inside SessionView: give each a Back layer.
watch(
  () => files.state.changesOpen,
  (open) => {
    if (open) navPush('changed-files')
  },
)
watch(
  () => files.state.viewer !== null,
  (open) => {
    if (open) navPush('file-viewer')
  },
)

// ── PR badge count (C1) ──────────────────────────────────────────────────────
const prBadgeCount = computed(() => {
  const items = prs.state.items
  if (!items) return 0
  // Bot PRs never show on the PR screen, so they are not counted either.
  return items.filter((pr) => prNeedsReview(pr) && !isBotPr(pr)).length
})

// ── Mention badge: mentions waiting for a reply (P18) ────────────────────────
const mentionBadgeCount = computed(() => mentionsToReply(mentions.state.items))

// ── Todo overdue badge count (the Todo tab) ──────────────────────────────────
const overdueBadgeCount = computed(() => {
  const todos = data.state.todos
  if (!todos) return 0
  const today = localYmd()
  return todos.filter((td) => !td.done && td.due_date && td.due_date < today).length
})

// ── Global notice rendering (A2) ────────────────────────────────────────────
/** Map a raw host error code to a friendly translated message. */
const friendlyNotice = session.friendlyNotice

// Mirrored connection state (local refs for the template).
const status = ref<ConnStatus>('idle')
const hostFp = ref<string | null>(null)
const lastError = ref<string | null>(null)
const live = ref(false)
const decodeErrors = ref(0)
const auth = ref<AuthState | null>(null)

// Keep connection-state watchers in the root component scope. Creating these
// inside `onLink` would associate them with the LinkEntryView emit scope; they
// would then stop as soon as that view unmounts for the OTP screen.
watch(
  () => conn.value?.state.status.value ?? 'idle',
  (v) => (status.value = v),
  { immediate: true },
)
watch(
  () => conn.value?.state.hostFingerprint.value ?? null,
  (v) => (hostFp.value = v),
  { immediate: true },
)
watch(
  () => conn.value?.state.lastError.value ?? null,
  (v) => (lastError.value = v),
  { immediate: true },
)
watch(
  () => conn.value?.state.live.value ?? false,
  (v) => (live.value = v),
  { immediate: true },
)
watch(
  () => conn.value?.state.decodeErrors.value ?? 0,
  (v) => (decodeErrors.value = v),
  { immediate: true },
)
watch(
  () => conn.value?.state.auth.value ?? null,
  // The verdict's screen change (session / back to OTP) is the session's.
  (v) => (auth.value = v),
  { immediate: true },
)

// Composer selectors. These are kept in lock-step with the desktop: the Host
// pushes its live selection via `run_meta` (mirrored below) and a local edit is
// Permission mode is mirrored from the Host. `applyingMeta` suppresses the echo
// so a mirrored value doesn't bounce back.
const permissionMode = ref('')
let applyingMeta = false
watch(
  () => store.state.runMeta,
  (m) => {
    applyingMeta = true
    permissionMode.value = m.permissionMode
    void nextTick(() => {
      applyingMeta = false
    })
  },
  { deep: true, immediate: true },
)
function pushMeta(): void {
  if (applyingMeta) return
  const id = runId.value
  if (!id) return
  conn.value?.sendCommand(
    setRunMetaCmd(id, {
      permissionMode: permissionMode.value,
    }),
  )
}
function onPermissionMode(v: string): void {
  permissionMode.value = v
  pushMeta()
}

/** Pin (or unpin) a model for the bound run. Only available on a Host with
 * `settings_driven_runs`; a refused ack surfaces a notice. */
function onSelectModelPin(model: string | null): void {
  const id = runId.value
  if (!id) return
  conn.value?.sendCommand(setRunModelPinCmd(id, model), (accepted, reason) => {
    if (!accepted) {
      store.state.notice = reason ? friendlyNotice(reason) : t('controller.app.hostRejected')
    }
  })
}

function onSetEngine(engine: string | null): void {
  const id = runId.value
  if (!id) return
  conn.value?.sendCommand(setRunEngineCmd(id, engine), (accepted, reason) => {
    if (!accepted) {
      store.state.notice = reason ? friendlyNotice(reason) : t('controller.app.hostRejected')
    }
  })
}

const hasSettingsDriven = computed(() => hostHas(session.hostFeatures.value, FEATURE_SETTINGS_DRIVEN_RUNS))
const hasPreStartEngine = computed(() => hostHas(session.hostFeatures.value, FEATURE_PRE_START_ENGINE))

// Whether the bound run is currently executing. We flip it optimistically on
// send and clear it on a `done`.
const running = ref(false)
const sending = ref(false)

onMounted(() => {
  loadMarkdown()
  window.addEventListener('popstate', onPopState)
  // Re-attach with a stored token (once per page: not again after a layout switch).
  session.boot()
})

onBeforeUnmount(() => {
  // The connection outlives this screen (the desktop layout takes it over past
  // the breakpoint); Root closes it.
  window.removeEventListener('popstate', onPopState)
  offReset()
  offQuotaEngine()
  offLayout()
  // Leaving for the desktop layout: drop this screen's Back layers from the
  // browser history, so Back there does not walk through dead phone entries.
  const layers = navState.value.stack.length
  if (layers) history.go(-layers)
})

const onLink = session.onLink
const onGranted = session.onGranted
const onOtp = session.submitOtp
const useOtherLink = session.useOtherLink
const disconnect = session.disconnect

// A new connection (or a Disconnect) drops what this screen showed of the old one.
const offReset = session.onReset((reason) => {
  running.value = false
  sending.value = false
  if (reason !== 'disconnect') return
  noteEditorOpen.value = false
  noteDetailOpen.value = false
  todoEditor.value = null
  todoDetailId.value = null
  status.value = 'idle'
  hostFp.value = null
  lastError.value = null
  live.value = false
  decodeErrors.value = 0
  auth.value = null
})

// ── open run ────────────────────────────────────────────────────────────────
// The run in view. Starts at the link's run (what the QR was minted for) and
// moves as the user browses; null means the run browser is showing.
const runId = computed(() => store.state.activeRunId)
const runView = computed(() => (runId.value ? store.state.runs[runId.value] ?? null : null))
const pending = computed(() => store.pendingFor(runId.value))

// ── phone capture context (phone session composer's capture sheet) ────────────
// createCaptureSource requires runId (defined just above), so this lives here.
const captureSource = createCaptureSource(session, { runId })
provide(CAPTURE_KEY, {
  available: captureSource.available,
  threads: computed(() =>
    captureSource.threads.value.map((t) => ({
      id: t.id,
      title: t.title || t.channel || 'Thread',
      preview: t.preview ?? undefined,
    })),
  ),
  notes: computed(() =>
    captureSource.notes.value.map((n) => ({
      id: n.id,
      title: n.title || '(untitled)',
      preview: n.content?.split('\n').find((l) => l.trim()) ?? undefined,
    })),
  ),
  todos: computed(() =>
    captureSource.todos.value
      .filter((t) => !t.done)
      .map((t) => ({ id: t.id, title: t.text })),
  ),
  refresh: captureSource.refresh,
  link: captureSource.link,
})
const pendingElsewhere = computed(() => store.pendingElsewhere(runId.value))


// A new session being composed: the project it will be created in. Its run only
// exists once the Host accepts the first turn (the ack carries the new run id).
const draftProjectId = ref<string | null>(null)

function startNewSession(projectId: string): void {
  const wasOpen = !!runId.value || !!draftProjectId.value
  draftProjectId.value = projectId
  running.value = false
  if (!wasOpen) navPush('run')
}

/** Open a run: tell the Host to stream it, then show it. */
function openRun(id: string, pushLayer = true): void {
  // Opening it marks it seen on the Host (`open_run`), for every device.
  draftProjectId.value = null
  store.setActiveRun(id)
  store.clearAttention(id)
  conn.value?.openRun(id, store.historyQuery(id))
  if (pushLayer) navPush('run')
}

/** Scrolled to the top of the transcript: fetch the page above it. */
function loadOlder(): void {
  const id = runId.value
  const cursor = id ? store.requestOlder(id) : null
  if (!id || !cursor) return
  if (!conn.value?.sendCommand(requestHistoryCmd(id, cursor))) store.olderFailed(id)
}

// ── run actions (B4) ────────────────────────────────────────────────────────
// The open run's list row: what the ⋯ sheet offers depends on its type/status.
const runInfo = computed(() => (runId.value ? store.state.runList.find((r) => r.id === runId.value) ?? null : null))

/** Send a run action; a refusal becomes a friendly notice, `onDone` runs on success. */
function sendRunAction(cmd: CmdPayload, onDone?: (newRunId: string | null) => void): void {
  const sent = conn.value?.sendCommand(cmd, (accepted, reason, newRunId) => {
    if (!accepted) {
      store.state.notice = friendlyNotice(reason || 'action_failed')
      return
    }
    onDone?.(newRunId ?? null)
  })
  if (!sent) warnNotSent()
}
function onRunRename(id: string, title: string): void {
  sendRunAction(runRenameCmd(id, title))
}
function onRunTogglePin(id: string): void {
  const pinned = store.state.runList.find((r) => r.id === id)?.pinned ?? false
  sendRunAction(runSetPinnedCmd(id, !pinned))
}
function onRunMarkUnread(id: string): void {
  sendRunAction(runMarkUnreadCmd(id))
}
/** The Host clones the run and starts the clone (desktop parity): open it. */
function onRunRerun(id: string): void {
  sendRunAction(runRerunCmd(id), (newRunId) => {
    if (newRunId) openRun(newRunId)
  })
}
/** Leave the run only once the Host confirms it is gone. */
function onRunDelete(id: string): void {
  sendRunAction(runDeleteCmd(id), () => {
    if (runId.value === id) backToBrowser()
  })
}

/** Back to the browser: stop streaming the run we were reading (its prompts and
 * status still arrive) and refresh the list so it is not stale. */
function backToBrowser(): void {
  draftProjectId.value = null
  const id = runId.value
  store.clearActiveRun()
  if (id) conn.value?.closeRun(id)
  refreshRuns()
}

/** The session's on-screen Back. A worker opened from its conductor's screen
 * has that conductor's `run` layer under its own (perhaps past the dead entry
 * of the workers sheet it was opened from): go back through history (popstate
 * re-opens the conductor, the dead entry is consumed after) instead of
 * stacking a third layer. */
function onSessionBackButton(): void {
  const id = runId.value
  if (
    !navDriver.inFlight &&
    parentConductor(id, conductors.state.parentOf) &&
    topNav(navState.value) === 'run' &&
    openLayerBelowTop(navState.value, navLayerOpen) === 'run'
  ) {
    history.back()
    return
  }
  onSessionBack()
}

/** Back from a session: a worker goes back to its conductor, anything else to
 * the browser. */
function onSessionBack(pushLayer = true): void {
  const id = runId.value
  const parent = parentConductor(id, conductors.state.parentOf)
  if (!id || !parent) return backToBrowser()
  conn.value?.closeRun(id)
  // From browser Back the conductor's own `run` layer is still on the stack.
  openRun(parent, pushLayer)
}

// The workers strip reads the app state it needs from here.
provide(CONDUCTOR_STRIP_KEY, {
  store: conductors,
  enabled: hasConductorWorkers,
  activeRunId: runId,
  runList: computed(() => store.state.runList),
  pendingRunIds: computed(() => new Set(Object.keys(store.state.pendingByRun))),
  open: openRun,
})

// The Inbox names a worker's prompt by its conductor.
const workerParents = computed(() => conductors.state.parentOf)
const workerTitles = computed(() => {
  const out: Record<string, string> = {}
  for (const id of Object.keys(conductors.state.parentOf)) {
    const w = conductors.worker(id)
    if (w) out[id] = workerLabel(w)
  }
  return out
})

const refreshRuns = session.refreshRuns

// ── inbox ───────────────────────────────────────────────────────────────────
const syncInbox = session.syncInbox

/** The first tab: the prompts and run list, plus the lists behind the badges. */
function loadHome(): void {
  syncInbox()
  loadBadges()
}
/** The lists the tab bar badges count (PRs to review, mentions to reply to,
 * overdue todos) — each only when the Host serves it. */
const loadBadges = session.loadBadges

const inboxPending = computed(() =>
  aggregatePending(store.state.pendingQueues, store.state.pendingSeenAt),
)
const inboxCount = computed(() => pendingCount(store.state.pendingQueues))

// The open run finished while on this screen: its result was seen. The Host
// keeps that (`run_seen`), so the dot clears on every device. Re-checked when
// the run list changes (the Host re-sends it after every finished turn) and
// when the app comes back on screen.
function markActiveSeen(): void {
  const id = runId.value
  if (!id || !hasSeen.value || document.visibilityState !== 'visible') return
  const info = store.state.runList.find((r) => r.id === id)
  if (info && isUnread(info, true)) conn.value?.sendCommand(runSeenCmd(id))
}
watch(
  () => {
    const id = runId.value
    const info = id ? store.state.runList.find((r) => r.id === id) : undefined
    return info ? `${id}|${info.status}|${info.finished_at ?? ''}|${info.seen_at ?? ''}` : null
  },
  markActiveSeen,
)

// ── tapped reminder ───────────────────────────────────────────────────
// The session consumes `?open=todo` / `devdy:open-todo` and asks for the Todo
// tab (`showTodo` below), then that todo's detail as soon as a fresh list has it.
let focusOpenWait: { todoId: string; todos: unknown } | null = null
function showTodo(todoId: string | null): void {
  if (runId.value || draftProjectId.value) backToBrowser()
  onTab('todo')
  closeTodoEditor()
  closeTodoDetail()
  focusOpenWait = todoId ? { todoId, todos: data.state.todos } : null
  loadTodoTab()
}
watch(
  () => [data.state.todos, data.state.failed.todos] as const,
  ([todos, failed]) => {
    const wait = focusOpenWait
    if (!wait) return
    if (failed) {
      focusOpenWait = null
      return
    }
    if (todos === wait.todos) return
    focusOpenWait = null
    // Gone meanwhile (deleted / done elsewhere): the tab alone.
    const todo = todos?.find((x) => x.id === wait.todoId)
    if (todo && tab.value === 'todo') openTodoDetail(todo)
  },
)

function onTab(next: ControllerTab): void {
  createFor.value = null
  newSessionPickerOpen.value = false
  if (next !== tab.value) {
    data.clearError()
    prs.clearError()
    myPrs.clearError()
    mentions.clearError()
    slack.clearError()
  }
  // Leaving the tab, or tapping Setting / Project again, lands back on its
  // menu / project list.
  settingsPage.value = null
  projectNav.value = null
  awaitRunProject = null
  tab.value = next
  noteEditorOpen.value = false
  closeNoteDetail()
  closeTodoDetail()
  if (next === 'inbox') loadHome()
  else if (next === 'project') refreshRuns()
  else if (next === 'pr') {
    // Live statuses of the review sessions come from the run list.
    refreshRuns()
    if (onMyPrs.value) myPrs.load()
    else prs.load()
  } else if (next === 'radar') {
    loadRadar()
  } else if (next === 'mentions') {
    mentions.load()
  } else if (next === 'slack') {
    slack.load()
  } else if (next === 'processes') {
    loadProcesses()
  }
}

// ── PR tab: which of its lists shows (to review, or the user's own PRs) ──────
const prTab = ref<PrInboxTab>('review')
const onMyPrs = computed(() => hasMyPrs.value && prTab.value !== 'review')
function onPrTab(next: PrInboxTab): void {
  prTab.value = next
  if (onMyPrs.value) myPrs.load()
}

// ── tab header ──────────────────────────────────────────────────────────────
// One header for every tab: the tab's label as its title, then its actions on
// the right ("+" for something new, refresh). The lists show every project at
// once, so no header picks one. A Setting screen adds Back to its
// menu; a Project screen Back one level and its project's name ("Sessions · devdy").
const TAB_TITLES: Record<ControllerTab, string> = {
  inbox: 'controller.inbox.title',
  project: 'projects.title',
  pr: 'controller.tabs.pr',
  todo: 'controller.todo.title',
  note: 'controller.notes.title',
  radar: 'controller.tabs.radar',
  mentions: 'controller.tabs.mentions',
  slack: 'controller.slack.title',
  processes: 'controllerC3C5.processes.title',
  settings: 'controller.projectToggles.title',
}
/** The tab header's refresh (spinning, and disabled, while one is in flight). */
const headerRefresh = computed<{ label: string; busy: boolean; run: () => void } | null>(() => {
  switch (tab.value) {
    case 'pr':
      if (onMyPrs.value) {
        return { label: t('controller.prs.refresh'), busy: myPrs.state.refreshing, run: () => myPrs.refresh() }
      }
      return { label: t('controller.prs.refresh'), busy: prs.state.refreshing, run: () => prs.refresh() }
    case 'mentions':
      return { label: t('controller.mentions.refresh'), busy: mentions.state.refreshing, run: () => mentions.refresh() }
    case 'radar':
      return { label: t('controller.radar.refresh'), busy: radarLoading.value, run: loadRadar }
    case 'processes':
      return { label: t('controllerC3C5.processes.refresh'), busy: processesRefreshing.value, run: loadProcesses }
    default:
      return null
  }
})

const SETTINGS_TITLES: Record<SettingsPage, string> = {
  theme: 'controller.theme.title',
  language: 'settings.language',
  push: 'controller.push.title',
  focus: 'controller.focus.settings.title',
  sync: 'deviceSync.title',
}

/** The Setting screen open over its menu (null = the menu). */
const settingsPage = ref<SettingsPage | null>(null)
const onSettingsPage = computed(() => tab.value === 'settings' && settingsPage.value !== null)
const tabTitle = computed(() =>
  t(onSettingsPage.value ? SETTINGS_TITLES[settingsPage.value!] : TAB_TITLES[tab.value]),
)
function openSettingsPage(page: SettingsPage): void {
  data.clearError()
  settingsPage.value = page
  navPush('settings-page')
}

/** Setting → Refresh: re-fetch everything every tab shows. */
function refreshAll(): void {
  syncInbox()
  refreshRuns()
  if (hasPr.value) prs.reload()
  if (hasMyPrs.value) myPrs.load()
  if (hasMentions.value) mentions.reload()
  if (hasSlack.value) slack.reload()
  if (hasData.value) {
    loadTodoTab()
    data.loadNotes()
    if (toggleProjectId.value) data.loadToggles(toggleProjectId.value)
  }
}

const pushOn = computed(() => push.ui() === 'on')

// Attention notices: only surfaced when the host has the `attention` feature.
const attentionRunIds = computed(() =>
  hasAttention.value ? new Set(Object.keys(store.state.attentionByRun)) : new Set<string>(),
)
const activeRunAttention = computed(() =>
  hasAttention.value ? (store.state.attentionByRun[runId.value ?? ''] ?? []) : [],
)

/** Open the Inbox from a session (the "another run needs you" banner). */
function openInbox(): void {
  tab.value = 'inbox'
  backToBrowser()
  loadHome()
}

// Every accepted gate (pairing / reconnect) re-pulls in the session; it asks
// this screen to land on or re-open its run through the layout below.
const offLayout = session.setLayout({
  openRunIds: () => (store.state.activeRunId ? [store.state.activeRunId] : []),
  showRun(id, reason) {
    // Back from it lands on its project's Sessions (beneath an open run: no
    // layer of its own, Back there keeps returning to that run).
    const open = !!runId.value || !!draftProjectId.value
    if (reason !== 'tap' || runId.value !== id) showUnderProject(id, reason !== 'land' && !open)
    // The first landing shows the link's run in place; a notification opens it
    // as a tap in the list would (a Back layer, paged history).
    if (reason === 'land') store.setActiveRun(id)
    else if (reason === 'boot' || runId.value !== id) openRun(id)
  },
  showInbox: openInbox,
  showTodo,
  composerFor: (id) =>
    id === runId.value
      ? { permissionMode: permissionMode.value, running: running.value }
      : null,
  onOutboxStarted(id) {
    if (id === runId.value) running.value = true
  },
  onVisible: markActiveSeen,
  // The Host no longer has the run on screen: back to the browser, without a
  // `close_run` the Host would refuse too.
  closeRun(id) {
    if (runId.value !== id) return
    draftProjectId.value = null
    store.clearActiveRun()
    refreshRuns()
  },
})
const entries = computed(() => runView.value?.entries ?? [])
// A7: True while a run is open but its history replay hasn't finished yet.
const historyLoading = computed(() => !!runId.value && !runView.value?.historyDone && !entries.value.length)
// Usage / context metrics derived from the stream (desktop parity).
const contextTokens = computed(() => runView.value?.contextTokens ?? 0)
// `system.init` drops the `[1m]` suffix; re-attach it from the mirrored composer
// selection so 1M runs resolve to the 1M context limit rather than 200K.
const contextModel = computed(() =>
  remoteContextModel(
    runView.value?.model ?? null,
    running.value,
    runInfo.value?.model,
    store.state.runMeta.modelPin,
    store.state.runMeta.model,
  ),
)

// C5: Background Processes state.
const processList = computed<RemoteProcEntry[]>(() => store.state.processList)
const procCpuHistory = computed<number[]>(() => store.state.procCpuHistory)
const procRssHistory = computed<number[]>(() => store.state.procRssHistory)
const killing = ref<Set<string>>(new Set())
const killingPids = ref<Set<number>>(new Set())
const killError = ref<string | null>(null)
const cleaningUp = ref(false)

// A list request in flight: the header's refresh spins and waits.
const processesRefreshing = ref(false)
function loadProcesses(): void {
  if (processesRefreshing.value) return
  processesRefreshing.value = true
  const sent = conn.value?.sendCommand(listProcessesCmd(), () => {
    processesRefreshing.value = false
  })
  if (!sent) processesRefreshing.value = false
}
// The list itself also ends it (it may land before the ack).
watch(
  () => store.state.processList,
  () => (processesRefreshing.value = false),
)

/** A refused stop / cleanup, worded for the banner (never a raw code). */
function procError(action: 'kill' | 'killPid' | 'cleanup', reason: string | null | undefined): string {
  return t('controllerC3C5.processes.errors.message', {
    action: t(`controllerC3C5.processes.errors.${action}`),
    reason: t(`controllerC3C5.processes.errors.reason.${procErrorKind(reason)}`),
  })
}

function killProcess(id: string): void {
  if (killing.value.has(id)) return
  killing.value = new Set([...killing.value, id])
  killError.value = null
  conn.value?.sendCommand(killProcessCmd(id), (accepted, reason) => {
    killing.value = new Set([...killing.value].filter((x) => x !== id))
    if (!accepted) killError.value = procError('kill', reason)
    else loadProcesses()
  })
}

function killPid(pid: number): void {
  if (killingPids.value.has(pid)) return
  killingPids.value = new Set([...killingPids.value, pid])
  killError.value = null
  conn.value?.sendCommand(killPidCmd(pid), (accepted, reason) => {
    killingPids.value = new Set([...killingPids.value].filter((x) => x !== pid))
    if (!accepted) killError.value = procError('killPid', reason)
    else loadProcesses()
  })
}

/** Stop the leftover / orphan entries the screen shows (`ids`). */
function cleanupLeftovers(ids: string[]): void {
  if (cleaningUp.value || ids.length === 0) return
  cleaningUp.value = true
  killError.value = null
  conn.value?.sendCommand(cleanupLeftoversCmd(ids), (accepted, reason) => {
    cleaningUp.value = false
    if (!accepted) killError.value = procError('cleanup', reason)
    else loadProcesses()
  })
}

// Clear the running flag when the run reports a terminal status or the status is unknown.
// 'null' covers: switching to a run not yet in the store (status watcher fires, s=null →
// unlock the input immediately; the optimistic flag after send re-locks it once accepted).
watch(
  () => (runId.value ? store.state.runs[runId.value]?.status : null),
  (s) => {
    if (s === 'running') running.value = true
    else running.value = false
    sending.value = false
  },
  { immediate: true },
)

// Prefer the session's real title (from the Host's run-list snapshot, sent on
// pairing and refreshed when the run finishes). Fall back to a short run id when
// the run has not been titled yet.
const title = computed(() => {
  const id = runId.value
  if (!id) return draftProjectId.value ? t('controller.browser.newSession') : 'Run'
  const info = store.state.runList.find((r) => r.id === id)
  const runTitle = info && listedRunTitle(info)
  if (runTitle) return runTitle
  // A worker is not in the run list; its conductor's worker list names it.
  const worker = conductors.worker(id)
  return worker ? workerLabel(worker) : `Run ${id.slice(0, 8)}`
})

// The OTP screen's inline error: only while auth actually failed (not a
// transient transport error), so we don't scare the user on a reconnect blip.
const otpError = computed(() => (auth.value === 'failed' ? lastError.value : null))
const otpConnecting = computed(
  () =>
    auth.value === 'pending' ||
    status.value === 'joining' ||
    (status.value === 'handshaking' && !hostFp.value),
)
const shortFp = computed(() => (link.value ? link.value.host_fingerprint.slice(0, 12) : ''))

// SessionView derives this itself; the browser takes it as a prop so both
// screens show the same wording for the same connection state.
const browserStatusLabel = computed(() => {
  switch (status.value) {
    case 'joining':
      return t('controller.session.joining')
    case 'handshaking':
      return t('controller.session.securing')
    case 'connected':
      return live.value
        ? t('controller.session.connected')
        : t('controller.session.connectedWaiting')
    case 'reconnecting':
      return t('controller.session.reconnecting')
    case 'error':
      return t('controller.session.error')
    case 'disconnected':
      return t('controller.session.disconnected')
    default:
      return t('controller.session.idle')
  }
})

// Every screen's header reads the connection from here (reconnect bar,
// connection details popover).
provide(CONNECTION_KEY, {
  status,
  live,
  statusLabel: browserStatusLabel,
  hostFingerprint: hostFp,
  relayUrl: computed(() => link.value?.relay_url ?? null),
  reconnectAttempt: computed(() => conn.value?.state.reconnectAttempt.value ?? 0),
  downSince: computed(() => conn.value?.state.downSince.value ?? null),
  connectedSince: computed(() => conn.value?.state.connectedSince.value ?? null),
  disconnect,
  nudge: () => conn.value?.nudge(),
})

// ── composer / permission wiring ────────────────────────────────────────────
function warnNotSent(): void {
  store.state.notice = t('controller.app.notConnected')
}

// ── prewarm while typing (host feature `prewarm`) ─────────────────────────────
// Typing a follow-up to a finished run asks the Host to start its process now,
// so the send skips the cold start (same timing as the desktop composer:
// lib/composerPrewarm). Older Hosts lack the feature: nothing is sent.
const hasPrewarm = computed(() => hostHas(hostFeatures.value, 'prewarm'))
/** Sends one prewarm command; resolves on the Host's ack, rejects otherwise. */
function sendPrewarmCmd(cmd: ReturnType<typeof prewarmRunCmd>): Promise<void> {
  return new Promise((resolve, reject) => {
    if (!hasPrewarm.value) return resolve()
    const sent = conn.value?.sendCommand(cmd, (accepted) => (accepted ? resolve() : reject(new Error('rejected'))))
    if (!sent) reject(new Error('not sent'))
  })
}
const prewarm = new ComposerPrewarm({
  prewarm: (id, mode) => sendPrewarmCmd(prewarmRunCmd(id, mode)),
  release: (id) => sendPrewarmCmd(releasePrewarmCmd(id)),
  setTimer: (fn, ms) => setTimeout(fn, ms),
  clearTimer: (h) => clearTimeout(h as ReturnType<typeof setTimeout>),
})
/** The draft's last reported state (only reported once typed in). */
let draftHasContent = false
function updatePrewarm(): void {
  prewarm.update({
    runId: runId.value,
    hasDraft: draftHasContent,
    resumable: hasPrewarm.value && !running.value,
    permissionMode: permissionMode.value || null,
  })
}
function onDraftChange(has: boolean): void {
  draftHasContent = has
  updatePrewarm()
}
watch(runId, (_id, prev) => {
  draftHasContent = false
  prewarm.left(prev ?? null)
})
watch([running, permissionMode, hasPrewarm], () => {
  if (draftHasContent) updatePrewarm()
})
onBeforeUnmount(() => prewarm.dispose())

function onSend(turn: ComposerTurn): void {
  const id = runId.value
  // The turn borrows a prewarmed process, if any: it is not released.
  if (id) prewarm.sent(id)
  if (!id) {
    if (draftProjectId.value) sendNewSession(draftProjectId.value, turn)
    return
  }
  // B6: If the connection isn't active, queue the message in the outbox instead
  // of showing an error. It will be auto-sent on reconnect.
  if (!conn.value?.isActive) {
    session.outbox.enqueue({ runId: id, text: turn.text, mentions: turn.mentions, attachments: turn.attachments })
    turn.accept() // Clear the textarea; the outbox holds the message safely now.
    return
  }
  sendTurnNow(id, turn)
}

function sendTurnNow(id: string, turn: ComposerTurn): void {
  const cmd = sendTurnCmd(
    id,
    {
      text: turn.text,
      permissionMode: permissionMode.value,
      mentions: turn.mentions,
      attachments: turn.attachments,
    },
    running.value,
  )
  const sent = conn.value?.sendCommand(cmd, (accepted, reason) => {
    sending.value = false
    if (!accepted) {
      store.state.notice =
        reason === 'connection_lost' || reason === 'disconnected'
          ? t('controller.app.connectionLost')
          : reason
            ? friendlyNotice(reason)
            : t('controller.app.hostRejected')
      return
    }
    turn.accept()
    // Echo only after the Host confirms it accepted the command. This prevents
    // a reconnect race from showing (then losing) a turn the Host never saw.
    store.pushUser(
      id,
      turn.text,
      turn.attachments.map((a) => ({ media_type: a.mime, data: a.data_base64 })),
    )
    running.value = true
  })
  if (sent) {
    sending.value = true
  } else {
    sending.value = false
    warnNotSent()
  }
}

// ── offline outbox (B6) ─────────────────────────────────────────────────────
// Queued and sent by the session (it outlives a layout switch).
/** Queued messages are only ever shown in the run they were typed in. */
const runOutbox = computed(() =>
  runId.value ? session.outbox.entries.value.filter((e) => e.runId === runId.value) : [],
)

function onCancelOutbox(id: string): void {
  session.outbox.cancel(id)
}

/** First turn of a new session: the Host creates the run, subscribes us to it
 * and returns its id, then we switch the view onto it. */
function sendNewSession(projectId: string, turn: ComposerTurn): void {
  const cmd = newSessionCmd(projectId, {
    text: turn.text,
    permissionMode: permissionMode.value,
    mentions: turn.mentions,
    attachments: turn.attachments,
  })
  const sent = conn.value?.sendCommand(cmd, (accepted, reason, newRunId) => {
    sending.value = false
    if (!accepted || !newRunId) {
      store.state.notice =
        reason === 'connection_lost' || reason === 'disconnected'
          ? t('controller.app.connectionLost')
          : reason
            ? friendlyNotice(reason)
            : t('controller.app.hostRejected')
      return
    }
    turn.accept()
    // The user may have backed out while the Host was starting it.
    if (draftProjectId.value === projectId) {
      draftProjectId.value = null
      store.setActiveRun(newRunId)
    }
    store.pushUser(
      newRunId,
      turn.text,
      turn.attachments.map((a) => ({ media_type: a.mime, data: a.data_base64 })),
    )
    running.value = true
    refreshRuns()
  })
  if (sent) {
    sending.value = true
  } else {
    sending.value = false
    warnNotSent()
  }
}

function onCancel(): void {
  const id = runId.value
  if (!id) return
  if (!conn.value?.sendCommand(cancelRunCmd(id))) warnNotSent()
}

function onStopAttention(): void {
  const id = runId.value
  if (!id) return
  if (!conn.value?.sendCommand(cancelRunCmd(id))) warnNotSent()
}

/** Answer one prompt. It stays on screen until the Host confirms the
 * sidecar/broker accepted it (`permission_resolved`). */
function respond(req: PermissionRequest, decision: RemoteDecision, answers?: QuestionAnswers): void {
  if (!conn.value?.sendCommand(respondPermissionCmd(req.run_id, req.request_id, decision, answers))) {
    warnNotSent()
  }
}

function onDecide(decision: RemoteDecision): void {
  if (pending.value) respond(pending.value, decision)
}

function onAnswer(answers: QuestionAnswers): void {
  if (pending.value) respond(pending.value, 'allow_once', answers)
}

function onRequestFiles(): void {
  const id = runId.value
  if (id) conn.value?.sendCommand(listProjectFilesCmd(id))
}

// ── PR tab ───────────────────────────────────────────────────────────────────
/** Review / re-review a PR. Stays on the list (several can be started in a
 * row, like the desktop); the row turns into "Reviewing" and opens the session. */
async function onPrReview(key: string, again: boolean): Promise<void> {
  const pr = prs.state.items?.find((p) => p.key === key)
  const runId = again ? await prs.reviewAgain(key) : await prs.review(key)
  if (!runId) return
  // An existing session answered a plain Review: open it.
  if (!again && pr?.existing_run_id === runId) {
    openRun(runId)
    return
  }
  refreshRuns()
}

/** Start an AI check session for a GitHub mention. Opens the session when it already exists. */
async function onMentionCheckStart(key: string): Promise<void> {
  const item = mentions.state.items?.find((m) => m.key === key)
  if (item?.existing_run_id) {
    openRun(item.existing_run_id)
    return
  }
  const runId = await mentions.checkStart(key)
  if (!runId) return
  refreshRuns()
}

// Slack "+": add a thread by link into the header's project, then open it.
const slackAddOpen = ref(false)
function onSlackAdded(id: string): void {
  const existed = slack.state.threads?.some((t) => t.id === id) ?? false
  slackAddOpen.value = false
  store.state.notice = t(existed ? 'controller.slack.add.existing' : 'controller.slack.add.added')
  slack.load()
  slack.get(id)
}

/** A session started from a Slack thread: open it (Back returns to the thread). */
function onSlackOpenRun(id: string): void {
  refreshRuns()
  openRun(id)
}

/** Re-pull the saved prompt library (it is edited on the desktop). */
function onRequestSavedPrompts(): void {
  conn.value?.sendCommand(listSavedPromptsCmd())
}

// ── Handoff (C6) ─────────────────────────────────────────────────────────────
const handingOff = ref(false)

/** Cross-engine handoff: create the new run on the Host and navigate to it. */
function onHandoff(targetEngine: string): void {
  const id = runId.value
  // As on the desktop, the switch is not offered while the run is running.
  if (!id || handingOff.value || running.value) return
  handingOff.value = true
  // The Host builds the transcript from the whole run log (this device may
  // hold only a page of it), then starts the new run with this seed.
  const seed = t('controller.handoff.seed', { engine: '{engine}', path: '{path}' })
  const sent = conn.value?.sendCommand(handoffRunCmd(id, targetEngine, seed), (accepted, reason, newRunId) => {
    handingOff.value = false
    if (!accepted || !newRunId) {
      store.state.notice = reason ? friendlyNotice(reason) : t('controller.handoff.failed')
      return
    }
    openRun(newRunId)
    refreshRuns()
  })
  if (!sent) {
    handingOff.value = false
    warnNotSent()
  }
}

// ── Radar (C7) ───────────────────────────────────────────────────────────────
const radarSnapshots = ref<RadarSnapshotWire[]>([])
const radarLoading = ref(false)
const radarError = ref<string | null>(null)
const radarFetchedAt = ref<number | null>(null)

function loadRadar(): void {
  if (!hasRadar.value || radarLoading.value) return
  radarLoading.value = true
  radarError.value = null
  const sent = conn.value?.sendCommand(radarListCmd(), (accepted, reason) => {
    radarLoading.value = false
    if (!accepted) radarError.value = reason ?? 'unknown'
  })
  if (!sent) {
    radarLoading.value = false
    radarError.value = 'not_connected'
  }
}

/** Radar issue → a tracking todo in the issue's project; a toast either way. */
function radarCreateTodo(payload: { text: string; sourceUrl?: string; projectId: string }): void {
  const cmd = todoAddCmd({ text: payload.text, sourceUrl: payload.sourceUrl ?? null, projectId: payload.projectId })
  const sent = conn.value?.sendCommand(cmd, (accepted, reason) => {
    store.state.notice = accepted
      ? t('controller.radar.todoCreated')
      : t('controller.radar.todoFailed', { reason: friendlyNotice(reason || 'action_failed') })
  })
  if (!sent) store.state.notice = t('controller.app.notConnected')
}

// Apply radar frames from the connection.
watch(
  () => store.state.radarSnapshots,
  (snaps) => {
    if (snaps) {
      radarSnapshots.value = snaps
      radarFetchedAt.value = Date.now()
      radarLoading.value = false
    }
  },
)

// ── list scroll across a full-screen editor / session ───────────────────────
// Opening the note / todo editor (or a run) replaces the tab shell, so its list
// remounts at the top. Keep where each scroller was and put it back when the
// same tab shows again.
const shellBody = ref<HTMLElement | null>(null)
const shellShown = computed(
  () =>
    phase.value === 'session' &&
    !runId.value &&
    !draftProjectId.value &&
    !(tab.value === 'note' && (noteEditorOpen.value || noteDetailOpen.value)) &&
    !(tab.value === 'todo' && (todoEditor.value !== null || todoDetail.value !== null)) &&
    !slackThreadOpen.value,
)
// Which screen the shell shows: a Project tab level counts as its own.
const screenKey = computed(() => {
  const nav = projectNav.value
  return nav ? `${tab.value}|${nav.id}|${nav.view}|${nav.section ?? ''}` : tab.value
})
let savedScroll: { screen: string; tops: [number, number][] } | null = null
watch(shellShown, (shown) => {
  if (!shown) {
    // Before the shell unmounts (a pre-flush watcher): its DOM is still here.
    const root = shellBody.value
    if (!root) return
    const tops: [number, number][] = []
    root.querySelectorAll<HTMLElement>('*').forEach((el, i) => {
      if (el.scrollTop > 0) tops.push([i, el.scrollTop])
    })
    savedScroll = { screen: screenKey.value, tops }
    return
  }
  const saved = savedScroll
  savedScroll = null
  if (!saved || saved.screen !== screenKey.value || !saved.tops.length) return
  void nextTick(() => {
    const els = shellBody.value?.querySelectorAll<HTMLElement>('*')
    if (!els) return
    for (const [i, top] of saved.tops) {
      const el = els[i]
      if (el) el.scrollTop = top
    }
  })
})
</script>

<template>
  <LinkEntryView v-if="phase === 'link'" @link="onLink" @granted="onGranted" />

  <OtpEntryView
    v-else-if="phase === 'otp'"
    :short-fingerprint="shortFp"
    :connecting="otpConnecting"
    :error="otpError"
    @otp="onOtp"
    @other-link="useOtherLink"
  />

  <!-- The note editor is full height, like a session: no tab bar. -->
  <NoteEditorView
    ref="noteEditorRef"
    v-else-if="!runId && !draftProjectId && tab === 'note' && noteEditorOpen"
    :note="data.state.note"
    :note-id="data.state.noteId"
    :failed="data.state.failed.note"
    :projects="store.state.projectList"
    :default-project-id="createProjectId ?? ''"
    :busy="dataBusy"
    :error="data.state.error"
    :save="data.saveNote"
    :remove="data.deleteNote"
    @retry="data.state.noteId && data.loadNote(data.state.noteId)"
    @back="closeNoteEditor"
    @saved="onNoteSaved"
    @deleted="onNoteDeleted"
    @clear-error="data.clearError()"
  />

  <!-- A note's read-only detail (P22): full height; Edit opens the editor above. -->
  <NoteDetailView
    v-else-if="!runId && !draftProjectId && tab === 'note' && noteDetailOpen"
    :note="data.state.note"
    :failed="data.state.failed.note"
    :projects="store.state.projectList"
    :busy="dataBusy"
    :error="data.state.error"
    :render-text="renderText"
    :remove="data.deleteNote"
    @back="closeNoteDetail"
    @edit="openNoteEditor(false)"
    @retry="data.state.noteId && data.loadNote(data.state.noteId)"
    @deleted="onNoteDeleted"
    @clear-error="data.clearError()"
  />

  <!-- The todo editor too: full height, like the note editor. -->
  <TodoEditorView
    ref="todoEditorRef"
    v-else-if="!runId && !draftProjectId && tab === 'todo' && todoEditor"
    :todo="todoEditor.todo"
    :projects="store.state.projectList"
    :default-project-id="createProjectId ?? ''"
    :today="todoEditor.today"
    :busy="dataBusy"
    :error="data.state.error"
    :save="data.saveTodo"
    :remove="data.deleteTodo"
    @back="closeTodoEditor"
    @clear-error="data.clearError()"
  />

  <!-- A todo's read-only detail (P21): full height; Edit opens the editor above. -->
  <TodoDetailView
    v-else-if="!runId && !draftProjectId && tab === 'todo' && todoDetail"
    :todo="todoDetail"
    :projects="store.state.projectList"
    :today="localYmd()"
    :busy="dataBusy"
    :error="data.state.error"
    :render-text="renderText"
    :remove="data.deleteTodo"
    @back="closeTodoDetail"
    @edit="openTodoEditor(todoDetail)"
    @done="onTodoDetailDone"
    @reopen="data.toggleTodo(todoDetail.id)"
    @clear-error="data.clearError()"
  />

  <!-- Focus settings too: full height, Save in its header (P8). -->
  <FocusSettingsView
    ref="focusSettingsRef"
    v-else-if="!runId && !draftProjectId && tab === 'settings' && settingsPage === 'focus'"
    :settings="data.state.settings"
    :failed="data.state.failed.settings"
    :busy="dataBusy"
    :error="data.state.error"
    :save="data.saveSettings"
    @load="data.loadSettings()"
    @back="closeSettingsPage"
    @clear-error="data.clearError()"
  />

  <!-- A Slack thread: full height, its own header and reply box (P23). -->
  <SlackThreadView
    v-else-if="!runId && !draftProjectId && slackThreadOpen"
    :slack="slack"
    :projects="store.state.projectList"
    :recent-projects="recentProjects"
    :scope-project-id="null"
    :can-act="hasSlackActions"
    :can-translate="hasSlackAccounts"
    @back="slack.back()"
    @open-run="onSlackOpenRun"
  />

  <div v-else-if="!runId && !draftProjectId" class="app-shell flex h-dvh min-h-0 flex-col bg-background text-foreground">
    <ControllerHeader :title="tabTitle">
      <template v-if="onSettingsPage || onProjectPage" #leading>
        <HeaderButton
          class="-ml-1.5"
          :label="t('controller.data.back')"
          @click="onSettingsPage ? (settingsPage = null) : projectBack()"
        >
          <ChevronLeft class="h-4 w-4" :stroke-width="2" />
        </HeaderButton>
      </template>
      <!-- A project's screen names it: "Sessions · devdy". -->
      <template v-if="onProjectPage" #title>
        <div class="flex min-w-0 shrink items-center gap-1">
          <h1 class="shrink-0 text-base font-semibold">{{ projectPageTitle }}</h1>
          <span class="min-w-0 truncate text-base font-normal text-muted-foreground">· {{ navProjectName }}</span>
        </div>
      </template>
      <HeaderButton
        v-if="onProjectPage && projectNav?.view === 'sessions'"
        :label="t('controller.browser.newSession')"
        :disabled="status !== 'connected'"
        @click="startNewSession(projectNav.id)"
      >
        <Plus class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
      <HeaderButton
        v-if="tab === 'slack' && hasSlackActions"
        :label="t('controller.slack.add.button')"
        @click="openCreatePicker('slack')"
      >
        <Plus class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
      <HeaderButton
        v-if="tab === 'inbox'"
        :label="t('controller.browser.newSession')"
        :disabled="status !== 'connected' || !store.state.projectList.length"
        @click="openNewSessionPicker"
      >
        <Plus class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
      <HeaderButton
        v-if="(tab === 'todo' || tab === 'note') && hasData"
        :label="t(tab === 'todo' ? 'controller.todo.add' : 'controller.notes.add')"
        @click="openCreatePicker(tab === 'todo' ? 'todo' : 'note')"
      >
        <Plus class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
      <HeaderButton
        v-if="headerRefresh"
        :label="headerRefresh.label"
        :disabled="headerRefresh.busy"
        @click="headerRefresh.run()"
      >
        <RefreshCw class="h-4 w-4" :class="headerRefresh.busy && 'animate-spin'" :stroke-width="2" />
      </HeaderButton>
    </ControllerHeader>
    <div ref="shellBody" class="relative flex-1 min-h-0">
      <!-- P17c: the compact quota card leads the first tab. -->
      <HomeDashboardView
        v-if="tab === 'inbox'"
        :status="status"
        :pending="inboxPending"
        :runs="store.state.runList"
        :projects="store.state.projectList"
        :has-seen-state="hasSeen"
        :worker-parents="workerParents"
        :worker-titles="workerTitles"
        :attention-run-ids="attentionRunIds"
        :error="data.state.error"
        @open="openRun"
        @clear-error="data.clearError()"
      >
        <template v-if="quota.hasData.value" #quota>
          <QuotaCompactCard :accounts="quota.accounts.value" @open="quota.sheetOpen.value = true" />
        </template>
      </HomeDashboardView>
      <ProjectListView
        v-else-if="tab === 'project' && !projectNav"
        :status="status"
        :projects="store.state.projectList"
        :runs="store.state.runList"
        :has-settings="hasData"
        @sessions="(id) => openProjectPage(id, 'sessions')"
        @settings="(id) => openProjectPage(id, 'settings')"
      />
      <RunBrowserView
        v-else-if="tab === 'project' && projectNav?.view === 'sessions'"
        :status="status"
        :runs="store.state.runList"
        :pending-run-ids="Object.keys(store.state.pendingByRun)"
        :attention-run-ids="attentionRunIds"
        :has-seen-state="hasSeen"
        :project-id="projectNav.id"
        :has-run-actions="hasRunActions"
        @open="openRun"
        @run-rename="onRunRename"
        @run-toggle-pin="onRunTogglePin"
        @run-mark-unread="onRunMarkUnread"
        @run-rerun="onRunRerun"
        @run-delete="onRunDelete"
      />
      <ProjectSettingsMenuView
        v-else-if="tab === 'project' && projectNav && !projectNav.section"
        :project-id="projectNav.id"
        :toggles="data.state.toggles"
        @open="openProjectSection"
        @select="selectToggleProject"
      />
      <ProjectTogglesView
        v-else-if="tab === 'project' && projectNav?.section"
        :group="projectNav.section"
        :toggles="data.state.toggles"
        :project-id="projectNav.id"
        :error="data.state.error"
        :failed="data.state.failed.toggles"
        @select="selectToggleProject"
        @set="data.setToggle"
        @clear-error="data.clearError()"
      />
      <PrInboxView
        v-else-if="tab === 'pr'"
        :items="prs.state.items"
        :runs="store.state.runList"
        :refreshing="prs.state.refreshing"
        :fetched-at="prs.state.fetchedAt"
        :failed-accounts="prs.state.failedAccounts"
        :fetch-error="prs.state.fetchError"
        :failed="prs.state.loadFailed"
        :busy="prs.state.busy"
        :error="prs.state.error"
        :my-prs="hasMyPrs ? myPrs.state : null"
        :tab="prTab"
        @retry="prs.load()"
        @review="(key) => onPrReview(key, false)"
        @review-again="(key) => onPrReview(key, true)"
        @open="openRun"
        @clear-error="prs.clearError()"
        @update:tab="onPrTab"
        @retry-mine="myPrs.refresh()"
        @clear-mine-error="myPrs.clearError()"
        @my-pr-seen="(key) => myPrs.markItemSeen(key)"
        @my-pr-gone="store.state.notice = t('controller.prs.mine.gone')"
      />
      <MentionsView
        v-else-if="tab === 'mentions'"
        :items="mentions.state.items"
        :runs="store.state.runList"
        :refreshing="mentions.state.refreshing"
        :fetched-at="mentions.state.fetchedAt"
        :failed-accounts="mentions.state.failedAccounts"
        :fetch-error="mentions.state.fetchError"
        :failed="mentions.state.loadFailed"
        :busy="mentions.state.busy"
        :error="mentions.state.error"
        @retry="mentions.load()"
        @check-start="(key) => onMentionCheckStart(key)"
        @open="openRun"
        @clear-error="mentions.clearError()"
      />
      <SlackThreadsView
        v-else-if="tab === 'slack'"
        :threads="slack.state.threads"
        :projects="store.state.projectList"
        :failed="slack.state.loadFailed"
        :error="slackAddOpen ? null : slack.state.error"
        @open="(id) => slack.get(id)"
        @retry="slack.load()"
        @clear-error="slack.clearError()"
      />
      <TodoView
        v-else-if="tab === 'todo'"
        v-model:filter="todoFilter"
        v-model:query="todoQuery"
        :todos="data.state.todos"
        :projects="store.state.projectList"
        :error="data.state.error"
        :failed="data.state.failed.todos"
        :tick-request="todoTick"
        @open="openTodoDetail"
        @tick-taken="todoTick = null"
        @toggle="data.toggleTodo"
        @complete="data.completeTodo"
        @refresh="loadTodoTab"
        @clear-error="data.clearError()"
      />
      <NoteListView
        v-else-if="tab === 'note'"
        :notes="data.state.notes"
        :projects="store.state.projectList"
        :query="data.state.noteFilter.query"
        :error="data.state.error"
        :failed="data.state.failed.notes"
        @filter="(q) => data.loadNotes(null, q)"
        @open="openNoteDetail"
        @clear-error="data.clearError()"
      />
      <ProcessesView
        v-else-if="tab === 'processes'"
        :status="status"
        :entries="processList"
        :cpu-history="procCpuHistory"
        :rss-history="procRssHistory"
        :killing="killing"
        :killing-pids="killingPids"
        :kill-error="killError"
        :cleaning-up="cleaningUp"
        @kill="killProcess"
        @kill-pid="killPid"
        :can-manage="hasProcessesV2"
        @cleanup="cleanupLeftovers"
        @open-session="openRun"
        @clear-error="killError = null"
      />
      <RadarView
        v-else-if="tab === 'radar'"
        :snapshots="radarSnapshots"
        :loading="radarLoading"
        :error="radarError"
        :fetched-at="radarFetchedAt"
        :projects="store.state.projectList"
        :done-rules="store.state.radarDoneRules"
        :thresholds="store.state.radarThresholds"
        @retry="loadRadar"
        @create-todo="radarCreateTodo"
      />
      <SettingsMenuView
        v-else-if="tab === 'settings' && settingsPage === null"
        :push-on="hasPush ? pushOn : null"
        :focus="hasFocus && hasData"
        :sync="hasDeviceSync"
        @open="openSettingsPage"
        @refresh="refreshAll"
        @disconnect="disconnect"
      />
      <!-- 'focus' is its own full-height screen (above). -->
      <ThemeSettingsView v-else-if="tab === 'settings' && settingsPage === 'theme'" />
      <LanguageSettingsView v-else-if="tab === 'settings' && settingsPage === 'language'" />
      <PushSettingsView v-else-if="tab === 'settings' && settingsPage === 'push'" :push="push" />
      <DeviceSyncSettingsView v-else-if="tab === 'settings' && settingsPage === 'sync' && hasDeviceSync" />
      <SlackAddThreadSheet
        v-if="slackAddOpen && tab === 'slack'"
        :slack="slack"
        :project-id="createProjectId"
        :project-name="createProjectName"
        :accept-discord="hasDiscordThreads"
        @added="onSlackAdded"
        @close="slackAddOpen = false"
      />
      <ProjectPickerSheet
        v-if="createFor"
        :projects="store.state.projectList"
        selected=""
        allow-all
        :all-label="t('controller.groups.noProject')"
        :recent="recentProjects"
        @pick="onPickCreateProject"
        @close="createFor = null"
      />
      <ProjectPickerSheet
        v-if="newSessionPickerOpen"
        :projects="store.state.projectList"
        :selected="null"
        :allow-all="false"
        :recent="recentProjects"
        @pick="onPickNewSessionProject"
        @close="newSessionPickerOpen = false"
      />
      <!-- Sessions a crash / power loss interrupted (host feature run_recovery) -->
      <WebInterruptedRuns layout="phone" />
      <!-- A2: Global toast host (every tab), floating above the tab bar -->
      <GlobalToast :notice="store.state.notice" @clear="store.clearNotice()" />
    </div>
    <BottomTabBar
      :tab="tab"
      :inbox-count="inboxCount"
      :hidden="hiddenTabs"
      :pr-count="prBadgeCount"
      :mention-count="mentionBadgeCount"
      :overdue-count="overdueBadgeCount"
      @update:tab="onTab"
    />
  </div>

  <SessionView
    v-else
    :allow-always="hasRemember"
    :run-key="runId ?? (draftProjectId ? `draft:${draftProjectId}` : null)"
    :title="title"
    :status="status"
    :live="live"
    :host-fingerprint="hostFp"
    :decode-errors="decodeErrors"
    :run-id="runId"
    :run-info="runInfo"
    :run-pinned="runInfo?.pinned ?? false"
    :run-protected="runInfo?.protected ?? false"
    :has-run-actions="hasRunActions"
    :can-edit-messages="true"
    :notice="store.state.notice"
    :entries="entries"
    :has-older="runView?.hasOlder ?? false"
    :loading-older="runView?.loadingOlder ?? false"
    :running="running && live"
    :pending="pending"
    :pending-elsewhere="pendingElsewhere"
    :attention="activeRunAttention"
    :render-text="renderText"
    :slash-commands="store.state.slashCommands"
    :saved-prompts="store.state.savedPrompts"
    :project-files="store.state.projectFiles"
    :model-pin="store.state.runMeta.modelPin"
    :has-settings-driven="hasSettingsDriven"
    :effective-engine="store.state.runMeta.engine || 'claude'"
    :discovered-models="store.state.discoveredModels"
    :permission-mode="permissionMode"
    :sending="sending"
    :context-tokens="contextTokens"
    :context-model="contextModel"
    :history-loading="historyLoading"
    :outbox-entries="runOutbox"
    @send="onSend"
    @draft-change="onDraftChange"
    @cancel="onCancel"
    @stop-attention="onStopAttention"
    @decide="onDecide"
    @answer="onAnswer"
    @back="onSessionBackButton"
    @open-inbox="openInbox"
    @clear-notice="store.clearNotice()"
    @cancel-outbox="onCancelOutbox"
    @update:permission-mode="onPermissionMode"
    @select-model-pin="onSelectModelPin"
    :has-handoff="hasHandoff"
    :has-pre-start-engine="hasPreStartEngine"
    :settings-default-engine="store.state.runMeta.defaultEngine"
    :settings-default-model="store.state.runMeta.defaultModel || null"
    @request-files="onRequestFiles"
    @request-saved-prompts="onRequestSavedPrompts"
    @load-older="loadOlder"
    @run-rename="onRunRename"
    @run-toggle-pin="onRunTogglePin"
    @run-mark-unread="onRunMarkUnread"
    @run-rerun="onRunRerun"
    @run-delete="onRunDelete"
    @handoff="onHandoff"
    @set-engine="onSetEngine"
  >
  </SessionView>

  <!-- P17b: the one quota sheet, opened from any quota pill or card. -->
  <QuotaSheet />
</template>
