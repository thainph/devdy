<script setup lang="ts">
/**
 * Devdy Remote Controller — root app. A standalone, Tauri-free web client that
 * drives the paired Host over the relay. Flow:
 *   1. A valid stored token → auto-reattach (skip entry) → the run it was on.
 *   2. Otherwise: LinkEntryView → connect + wait for the Host OTP gate →
 *      OtpEntryView → on success (session_token) → the link's run.
 *
 * Once paired, the device can drive EVERY run on the Host (SRS BR-005 v1.1).
 * Behind the session screen sit bottom tabs — Inbox (quota, running sessions
 * with those asking for the user first, unread results) · Runs · PR ·
 * Mentions · More (Todo, Notes, Slack, Radar, Processes, Setting). A fresh link pairing lands on the link's run; re-opening the
 * app lands on the Inbox.
 */
import { computed, nextTick, onBeforeUnmount, onMounted, provide, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { useMarkdown } from '@/lib/markdown'
import { mergeContextModel } from '@/lib/contextLimits'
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
import ControllerHeader from './components/ControllerHeader.vue'
import QuotaIndicator from './components/QuotaIndicator.vue'
import QuotaCompactCard from './components/QuotaCompactCard.vue'
import QuotaSheet from './components/QuotaSheet.vue'
import { SHEET_NAV_KEY } from './sheetNav'
import { QUOTA_KEY, createQuotaContext } from './quotaContext'
import HeaderButton from './components/HeaderButton.vue'
import ConnectionBadge from './components/ConnectionBadge.vue'
import SettingsMenuView from './components/SettingsMenuView.vue'
import PushSettingsView from './components/PushSettingsView.vue'
import ThemeSettingsView from './components/ThemeSettingsView.vue'
import { Activity, BarChart2, ChevronLeft, MessageSquareDashed, Plus, RefreshCw } from 'lucide-vue-next'
import { isToggleGroup, type SettingsPage } from './settingsMenu'
import ProjectPickerSheet from './components/ProjectPickerSheet.vue'
import { concreteProject, rememberProject, validScope } from '@/lib/controllerProjectScope'
import { createDataStore } from './dataStore'
import { useControllerErrors } from './focusErrors'
import { setAppearance } from './appearance'
import { createPushStore } from './pushStore'
import { createPrStore } from './prStore'
import { CONDUCTOR_STRIP_KEY, createConductorStore } from './conductorStore'
import { createFileStore, FILE_STORE_KEY } from './fileStore'
import {
  focusOpenFromMessage,
  focusOpenFromSearch,
  withoutFocusOpen,
  type FocusOpen,
  runOpenFromMessage,
  runOpenFromSearch,
  withoutRunOpen,
} from '@/lib/remotePush'
import { createMentionsStore } from './mentionsStore'
import { createSlackStore } from './slackStore'
import BottomTabBar, { type ControllerTab } from './components/BottomTabBar.vue'
import GlobalToast from './components/GlobalToast.vue'
import MoreSheet, { type MoreEntry } from './components/MoreSheet.vue'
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
import { hostErrorKey } from '@/lib/controllerHostErrors'
import type { PermissionRequest } from '@/components/PermissionPrompt.vue'
import { aggregatePending, isUnread, pendingCount } from '@/lib/remoteInbox'
import { parentConductor, workerLabel } from '@/lib/remoteConductor'
import { gapBackfillRun, planReauth } from '@/lib/controllerResync'
import type { ComposerTurn } from './components/SessionComposer.vue'
import type { AuthState, ConnStatus, SecretSource } from './connection'
import { createConnection, type ControllerConnectionLike } from './connectionFactory'
import { createRunStore } from './runStore'
import { createOutbox, type OutboxEntry } from './outbox'
import * as tokenStore from './sessionTokenStore'
import { CONNECTION_KEY } from './connectionContext'
import type { LoginGrant } from './login'
import {
  cancelRunCmd,
  cleanupLeftoversCmd,
  handoffRunCmd,
  listPendingCmd,
  hostHas,
  killPidCmd,
  killProcessCmd,
  listProcessesCmd,
  listProjectFilesCmd,
  listSavedPromptsCmd,
  listProjectsCmd,
  listRunsCmd,
  radarListCmd,
  todoAddCmd,
  requestHistoryCmd,
  runDeleteCmd,
  runMarkUnreadCmd,
  runRenameCmd,
  runRerunCmd,
  runSetPinnedCmd,
  newSessionCmd,
  parseSessionLink,
  respondPermissionCmd,
  runSeenCmd,
  sendTurnCmd,
  setRunMetaCmd,
  type CmdPayload,
  FEATURE_MENTIONS,
  FEATURE_SLACK,
  type NoteSummary,
  type QuestionAnswers,
  type RadarSnapshotWire,
  type RemoteDecision,
  type RemoteProcEntry,
  type SessionLinkPayload,
  type TodoInfo,
} from './protocol'
import { localYmd } from '@/lib/todoDue'
import { isRunning as runIsRunning, listedRunTitle, prNeedsReview } from '@/lib/remoteDashboard'
import { mentionsToReply } from '@/lib/remoteMentions'
import { procErrorKind } from '@/lib/remoteProcs'
import { TODO_FILTERS, splitTodoText, type TodoFilter } from '@/lib/remoteTodos'
import type { PendingDone } from '@/lib/remoteTodoUndo'
import { useStoredChoice } from './composables/useStoredChoice'

const { t, te } = useI18n()
const { renderText, loadMarkdown } = useMarkdown()

// A catch-up whose cached window could not be read asks for a fresh tail.
const store = createRunStore({
  refetch: (id, cursor) => !!conn.value?.sendCommand(requestHistoryCmd(id, cursor)),
})
const conn = shallowRef<ControllerConnectionLike | null>(null)

// B6: Offline message queue — messages typed while disconnected.
const outboxModule = createOutbox()
const outboxEntries = ref<OutboxEntry[]>([])

// Todo / Note / project-switch screens (FEATURE_DATA).
const errors = useControllerErrors()
/** A PR action's refusal: the PR tab's own codes, else the shared wording. */
function describePrError(reason: string | null): string {
  if (reason && te(`controller.prs.errors.${reason}`)) return t(`controller.prs.errors.${reason}`)
  return errors.describe(reason)
}
const data = createDataStore((cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false, errors.describe)
// Web Push (host feature `push`): this phone's notification switch.
const push = createPushStore((cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false)
// PR tab (host feature `pr`): the desktop PR Inbox and its review actions.
const prs = createPrStore((cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false, describePrError)
// A conductor's workers (host feature `conductor_workers`).
const conductors = createConductorStore((cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false)
// B3: the session's file viewer / changed files (read by SessionView via inject).
const files = createFileStore(
  (cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false,
  () => store.state.activeRunId,
  () => hostHas(conn.value?.state.hostFeatures.value ?? null, 'file_read'),
)
provide(FILE_STORE_KEY, files)
// P17: quota for the pills, the first tab's card and the one quota sheet.
const quota = createQuotaContext(
  store.state,
  () => (store.state.activeRunId ? engine.value || null : null),
  (cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false,
)
provide(QUOTA_KEY, quota)
/** A mentions action's refusal. */
function describeMentionsError(reason: string | null): string {
  if (reason && te(`controller.mentions.errors.${reason}`)) return t(`controller.mentions.errors.${reason}`)
  return errors.describe(reason)
}
/** A slack action's refusal. */
function describeSlackError(reason: string | null): string {
  if (reason && te(`controller.slack.errors.${reason}`)) return t(`controller.slack.errors.${reason}`)
  const key = hostErrorKey(reason)
  if (key) return t(key)
  return errors.describe(reason)
}
// GitHub Mentions tab (host feature `mentions`).
const mentions = createMentionsStore((cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false, describeMentionsError)
// Slack Threads tab (host feature `slack_threads`).
const slack = createSlackStore((cmd, onAck) => conn.value?.sendCommand(cmd, onAck) ?? false, describeSlackError)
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
// ── shared project scope ─────────────────────────────────────────────────────
// One project (null = all) that Sessions, Todo, Notes and Setting follow,
// picked from the header title or Setting's Project row, kept on this device
// with the recently used ones (`@/lib/controllerProjectScope`).
const SCOPE_KEY = 'devdy.controller.projectScope'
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
    // Storage unavailable: the scope lasts for this visit only.
  }
}
const storedScope = ref<string | null>(((v) => (typeof v === 'string' ? v : null))(readStored(SCOPE_KEY)))
const recentProjects = ref<string[]>(
  ((v) => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []))(readStored(RECENT_KEY)),
)
const projectScope = computed(() => validScope(store.state.projectList, storedScope.value))
/** The project the Setting switches work on (they need one, never "all"). */
const settingsProjectId = computed(() =>
  concreteProject(store.state.projectList, projectScope.value, recentProjects.value),
)
const pickerOpen = ref(false)

function openPicker(): void {
  pickerOpen.value = true
  navPush('project-picker')
}

// The Inbox's "+": pick the project, then the usual new-session draft.
const newSessionPickerOpen = ref(false)

function openNewSessionPicker(): void {
  newSessionPickerOpen.value = true
  navPush('project-picker')
}

function onPickNewSessionProject(id: string | null): void {
  newSessionPickerOpen.value = false
  if (id) startNewSession(id)
}

function openMoreSheet(): void {
  moreOpen.value = true
  navPush('more-sheet')
}

function closeMoreSheet(): void {
  moreOpen.value = false
}

function onMoreNavigate(next: ControllerTab): void {
  onTab(next)
}

// The Todo tab's search and filter, kept across the detail and the editor (the
// filter on this device too); its project is the shared scope ('' = all).
const todoProjectId = computed<string>({
  get: () => projectScope.value ?? '',
  set: (id) => setScope(id || null),
})
const todoFilter = useStoredChoice<TodoFilter>('devdy.controller.todoFilter', TODO_FILTERS, 'today')
const todoQuery = ref('')
const toggleProjectId = ref<string | null>(null)
const dataBusy = computed(() => data.state.pending > 0)

// What the Host supports (`session_token.host_features`). An older Host sends
// none: hide what it would only refuse rather than let it fail on use.
const hostFeatures = computed(() => conn.value?.state.hostFeatures.value ?? null)
const hasData = computed(() => hostHas(hostFeatures.value, 'data'))
const hasInbox = computed(() => hostHas(hostFeatures.value, 'inbox'))
const hasRemember = computed(() => hostHas(hostFeatures.value, 'remember'))
const hasPush = computed(() => hostHas(hostFeatures.value, 'push'))
// The Host has the working hours & reminders settings (Setting → Focus).
const hasFocus = computed(() => hostHas(hostFeatures.value, 'focus'))
// The Host serves the PR inbox (the PR tab).
const hasPr = computed(() => hostHas(hostFeatures.value, 'pr'))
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
// Extra More-sheet entries for gated features, each hidden without its host
// feature (Todo, Notes and Settings are the sheet's own). Work first, then Monitor.
const moreExtraEntries = computed<MoreEntry[]>(() => {
  const entries: MoreEntry[] = []
  if (hasSlack.value) {
    entries.push({ id: 'slack', icon: MessageSquareDashed, label: t('controller.more.slack'), tab: 'slack', group: 'work' })
  }
  if (hasRadar.value) {
    entries.push({ id: 'radar', icon: BarChart2, label: t('controller.radar.moreLabel'), tab: 'radar', group: 'track' })
  }
  if (hasProcesses.value) {
    entries.push({ id: 'processes', icon: Activity, label: t('controllerC3C5.processes.title'), tab: 'processes', group: 'track' })
  }
  return entries
})

// Setting stays: it also holds this phone's look, notifications and Disconnect.
const DATA_TABS: ControllerTab[] = ['todo']
// Tabs the Host cannot serve (the primary ones leave the tab bar; landing on
// one goes back to the Inbox). Unknown until the token arrives: show the
// long-standing tabs rather than flicker.
const hiddenTabs = computed<ControllerTab[]>(() => {
  // A tab that is new to the Host stays hidden until it says it has it.
  const hidden: ControllerTab[] = []
  if (!hasPr.value) hidden.push('pr')
  if (!hasMentions.value) hidden.push('mentions')
  if (hostFeatures.value !== null && !hasData.value) hidden.push(...DATA_TABS)
  if (hostFeatures.value !== null && !hasProcesses.value) hidden.push('processes')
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
type Phase = 'link' | 'otp' | 'session'
const phase = ref<Phase>('link')

const link = ref<SessionLinkPayload | null>(null)

// Bottom tab while no session is open. The Inbox is the home screen.
const tab = ref<ControllerTab>('inbox')
// Whether the first authentication opens the link's run. True for a link just
// scanned (that run is what the QR was for); false when re-opening the app on a
// stored token, which should land on the Inbox instead of an old run.
let landOnLinkRun = true

// ── More sheet (C1) ──────────────────────────────────────────────────────────
const moreOpen = ref(false)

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
      // A worker goes back to its conductor (B1), anything else to the browser.
      if (runId.value) onSessionBack(false)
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
    case 'more-sheet':
      moreOpen.value = false
      break
    case 'project-picker':
      pickerOpen.value = false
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
    case 'more-sheet':
      return moreOpen.value
    case 'project-picker':
      return pickerOpen.value || newSessionPickerOpen.value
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

// A Slack thread opened from the More sheet's Slack list is full screen: Back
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
  return items.filter(prNeedsReview).length
})

// ── Mention badge: mentions waiting for a reply (P18) ────────────────────────
const mentionBadgeCount = computed(() => mentionsToReply(mentions.state.items))

// ── Todo overdue badge count (More sheet's Todo entry) ───────────────────────
const overdueBadgeCount = computed(() => {
  const todos = data.state.todos
  if (!todos) return 0
  const today = localYmd()
  return todos.filter((td) => !td.done && td.due_date && td.due_date < today).length
})

// ── Global notice rendering (A2) ────────────────────────────────────────────
/** Map a raw host error code to a friendly translated message. */
function friendlyNotice(raw: string): string {
  const key = hostErrorKey(raw)
  if (key) return t(key)
  if (te(`controller.errors.${raw}`)) return t(`controller.errors.${raw}`)
  // Unknown code: show generic message with the raw code as secondary text
  return `${t('controller.app.hostRejected')} (${raw})`
}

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
  (v) => {
    auth.value = v
    if (v === 'authenticated') phase.value = 'session'
    // On failure stay on the OTP screen so the user can retry (unless we are
    // reconnecting with a token — then fall back to OTP entry).
    else if (v === 'failed') phase.value = 'otp'
  },
  { immediate: true },
)

// Composer selectors. These are kept in lock-step with the desktop: the Host
// pushes its live selection via `run_meta` (mirrored below) and a local edit is
// pushed straight back with `set_run_meta`. `applyingMeta` suppresses the echo so
// a mirrored value doesn't bounce back to the Host.
const engine = ref('')
const model = ref('')
const permissionMode = ref('')
let applyingMeta = false
watch(
  () => store.state.runMeta,
  (m) => {
    applyingMeta = true
    engine.value = m.engine
    model.value = m.model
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
      engine: engine.value,
      model: model.value,
      permissionMode: permissionMode.value,
    }),
  )
}
function onEngine(v: string): void {
  engine.value = v
  pushMeta()
}
function onModel(v: string): void {
  model.value = v
  pushMeta()
}
function onPermissionMode(v: string): void {
  permissionMode.value = v
  pushMeta()
}
/** Switching account is a Host-side operation with real work behind it
 * (transcript mirroring), so we send it explicitly and let the Host's
 * `run_meta` push decide what actually landed rather than echoing optimistically. */
function onClaudeAccount(v: string): void {
  const id = runId.value
  if (!id) return
  conn.value?.sendCommand(setRunMetaCmd(id, { claudeAccountId: v }))
}

// Whether the bound run is currently executing. We flip it optimistically on
// send and clear it on a `done`.
const running = ref(false)
const sending = ref(false)

onMounted(() => {
  loadMarkdown()
  window.addEventListener('popstate', onPopState)
  const token = tokenStore.load()
  const hashLink = parseHashLink()
  // A URL link for a DIFFERENT HOST is an explicit intent to connect THERE — it
  // must override a stale stored token, or we would auto-reattach to the old
  // host and fail with a confusing "fingerprint mismatch / MITM" error.
  //
  // A link for the same host but a different RUN is NOT a different session any
  // more: one paired device drives every run, so we keep the token and simply
  // open the run the link names.
  if (hashLink && token && hashLink.host_fingerprint !== token.host_fingerprint) {
    tokenStore.clear()
    void store.clearCache()
    onLink(hashLink)
    return
  }
  // Token reconnect: a still-fresh token (for the same host) skips the OTP. A
  // link for that same host still decides WHICH run we land on.
  if (token) {
    link.value = {
      relay_url: token.relay_url,
      host_fingerprint: token.host_fingerprint,
      rendezvous_code: token.rendezvous_code,
      run_id: hashLink?.run_id ?? token.run_id,
      link_secret: token.link_secret,
    }
    tokenStore.touch()
    landOnLinkRun = !!hashLink
    startConnection({ mode: 'session', token: token.token })
    phase.value = 'session'
  }
  // No token → stay on LinkEntryView (phase 'link'), which parses the hash itself.
})

/** Parse a session link from the URL hash (mirrors LinkEntryView), or null. */
function parseHashLink(): SessionLinkPayload | null {
  const hash = window.location.hash.replace(/^#/, '')
  if (!hash) return null
  try {
    return parseSessionLink(
      hash.includes('=') || hash.startsWith('{') ? hash : decodeURIComponent(hash),
    )
  } catch {
    return null
  }
}

onBeforeUnmount(() => {
  conn.value?.close()
  document.removeEventListener('visibilitychange', onVisibility)
  navigator.serviceWorker?.removeEventListener('message', onWorkerMessage)
  window.removeEventListener('popstate', onPopState)
})

/** Parsed a link (from hash or paste) — connect IMMEDIATELY (join + pubkey
 * handshake) so the desktop shows its OTP, then show the OTP entry screen. The
 * session key is derived later, once the user submits the OTP. */
function onLink(payload: SessionLinkPayload): void {
  link.value = payload
  landOnLinkRun = true
  phase.value = 'otp'
  startConnection(null)
}

/** Password login succeeded: keep the granted link + token exactly like a
 * token from a link session, then continue on the normal session path. */
function onGranted(grant: LoginGrant): void {
  tokenStore.save({ ...grant.link, token: grant.token })
  link.value = grant.link
  // A password login is "find my host", not "open this run".
  landOnLinkRun = false
  phase.value = 'session'
  startConnection({ mode: 'session', token: grant.token })
}

/** The user submitted an OTP — derive the key + fire the gate on the live
 * connection (safe to call again to retry a wrong code). */
function onOtp(otp: string): void {
  if (!link.value) return
  // A connection that stopped (e.g. the host signed out our stored token) is
  // closed for good; the code goes to a fresh one.
  if (!conn.value || conn.value.state.status.value === 'error') startConnection(null)
  conn.value?.submitOtp(otp)
}

/** Build a connection for the current link + secret source and wire its refs.
 * `secret` is null for a fresh OTP link (the OTP arrives later via submitOtp). */
function startConnection(secret: SecretSource | null): void {
  if (!link.value) return
  conn.value?.close()
  store.reset()
  data.reset()
  prs.reset()
  conductors.reset()
  files.reset()
  mentions.reset()
  slack.reset()
  running.value = false
  sending.value = false
  const c = createConnection(link.value, secret, (p) => {
    store.apply(p)
    data.apply(p)
    push.apply(p)
    prs.apply(p)
    conductors.apply(p)
    // Workers are not in the run list: their status comes with their conductor's.
    if (p.kind === 'conductor_workers') {
      for (const w of p.workers) {
        const view = store.state.runs[w.id]
        if (view && view.status !== w.run_status) view.status = w.run_status
      }
    }
    files.apply(p)
    mentions.apply(p)
    slack.apply(p)
    if (p.kind === 'appearance') setAppearance(p)
  })
  c.historyCursorFor = (id) => store.historyQuery(id)
  conn.value = c
  // Never show a transcript cached from another Host: check the cache's Host
  // before the first history request goes out.
  const fp = link.value.host_fingerprint
  void store
    .bindCacheHost(fp)
    .catch(() => {})
    .then(() => {
      if (conn.value === c) void c.connect()
    })
}

function disconnect(): void {
  tokenStore.clear()
  void store.clearCache()
  conn.value?.close()
  conn.value = null
  store.reset()
  data.reset()
  prs.reset()
  conductors.reset()
  files.reset()
  mentions.reset()
  slack.reset()
  noteEditorOpen.value = false
  noteDetailOpen.value = false
  todoEditor.value = null
  todoDetailId.value = null
  link.value = null
  phase.value = 'link'
  status.value = 'idle'
  hostFp.value = null
  lastError.value = null
  live.value = false
  decodeErrors.value = 0
  auth.value = null
  running.value = false
}

/** The OTP screen's "Use another link": drop the pending link — and the URL
 * hash it came from, or the link screen would pick it up again — and go back
 * to link entry. */
function useOtherLink(): void {
  conn.value?.close()
  conn.value = null
  link.value = null
  if (window.location.hash) {
    history.replaceState(history.state, '', window.location.pathname + window.location.search)
  }
  phase.value = 'link'
}

// ── open run ────────────────────────────────────────────────────────────────
// The run in view. Starts at the link's run (what the QR was minted for) and
// moves as the user browses; null means the run browser is showing.
const runId = computed(() => store.state.activeRunId)
const runView = computed(() => (runId.value ? store.state.runs[runId.value] ?? null : null))
const pending = computed(() => store.pendingFor(runId.value))
const pendingElsewhere = computed(() => store.pendingElsewhere(runId.value))

// Which project the run browser is showing. Lives here (not inside the browser)
// so it survives opening a run and coming back — returning to the top-level
// project list every time would make moving between two runs tedious.
const browserProjectId = ref<string | null>(null)

// A new session being composed: the project it will be created in. Its run only
// exists once the Host accepts the first turn (the ack carries the new run id).
const draftProjectId = ref<string | null>(null)

function startNewSession(projectId: string): void {
  const wasOpen = !!runId.value || !!draftProjectId.value
  browserProjectId.value = projectId
  draftProjectId.value = projectId
  running.value = false
  if (!wasOpen) navPush('run')
}

/** Open a run: tell the Host to stream it, then show it. */
function openRun(id: string, pushLayer = true): void {
  // Remember where this run lives so Back lands on its project, not the root.
  const info = store.state.runList.find((r) => r.id === id)
  if (info) browserProjectId.value = info.project_id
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

function refreshRuns(): void {
  // The reply re-sends every active liveness notice.
  if (conn.value?.isActive) store.clearAttention()
  conn.value?.sendCommand(listRunsCmd())
  conn.value?.sendCommand(listProjectsCmd())
}

// ── inbox ───────────────────────────────────────────────────────────────────
/** Re-pull every open prompt (live ones that fired while this device was away
 * went nowhere) plus the run list the "recent sessions" section reads. */
function syncInbox(): void {
  const c = conn.value
  if (!c) return
  refreshRuns()
  // An older Host has no `list_pending`: live prompts are all it can offer.
  if (!hasInbox.value) return
  // One sync at a time; the one in flight covers this request too.
  const token = store.beginPendingSync()
  if (token === null) return
  const sent = c.sendCommand(listPendingCmd(), (accepted) => store.endPendingSync(token, accepted))
  if (!sent) store.endPendingSync(token, false)
}

/** The first tab: the prompts and run list, plus the lists behind the badges. */
function loadHome(): void {
  syncInbox()
  loadBadges()
}
/** The lists the tab bar and More sheet badges count (PRs to review, mentions
 * to reply to, overdue todos) — each only when the Host serves it. */
function loadBadges(): void {
  if (hasData.value) loadTodoTab()
  if (hasPr.value) prs.load()
  if (hasMentions.value) mentions.load()
}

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

function onVisibility(): void {
  // Pushes are held back while the app is on screen; say when that changes
  // (the socket may still carry this before the OS suspends the page).
  if (hasPush.value && auth.value === 'authenticated' && status.value === 'connected') {
    push.setVisible(document.visibilityState === 'visible')
  }
  if (document.visibilityState === 'hidden') return
  markActiveSeen()
  // The connection re-dials itself on wake; once live, catch up right away.
  if (auth.value === 'authenticated' && status.value === 'connected') syncInbox()
}
document.addEventListener('visibilitychange', onVisibility)

// A tapped notification (service worker → open window): show the Inbox or a run.
function onWorkerMessage(e: MessageEvent): void {
  const msg = e.data as { type?: unknown } | null
  if (msg?.type === 'devdy:open-inbox' && phase.value === 'session') openInbox()
  // A reminder: its todo (handled once the session is usable).
  const open = focusOpenFromMessage(msg)
  if (open) focusOpen.value = open
  // A tapped run-summary push: open that run directly.
  const openRunId = runOpenFromMessage(msg)
  if (openRunId && phase.value === 'session') {
    if (runId.value !== openRunId) openRun(openRunId)
  }
  // The browser rotated the push subscription: re-sync it with the Host.
  if (msg?.type === 'devdy:subscription-changed' && hasPush.value) void push.refresh()
}
navigator.serviceWorker?.addEventListener('message', onWorkerMessage)

// ── tapped reminder ───────────────────────────────────────────────────
// The worker posts `devdy:open-todo` to an open window, or opens one on
// `?open=todo&todo=<id>` (dropped from the address so a reload does not
// repeat it). Once the session is usable: the Todo tab, then that todo's
// editor as soon as a fresh list has it.
const focusOpen = ref<FocusOpen | null>(focusOpenFromSearch(window.location.search))
if (focusOpen.value) history.replaceState(history.state, '', withoutFocusOpen(window.location.href))

// A tapped run-summary notification opened a new window with ?run=<id>.
// Consume it once; a reload must not re-open the same run.
let bootRunId: string | null = runOpenFromSearch(window.location.search)
if (bootRunId) history.replaceState(history.state, '', withoutRunOpen(window.location.href))
let focusOpenWait: { todoId: string; todos: unknown } | null = null
watch(
  () =>
    [focusOpen.value, status.value === 'connected' && auth.value === 'authenticated', hostFeatures.value] as const,
  ([target, ready, features]) => {
    if (!target || !ready || features === null) return
    focusOpen.value = null
    if (!hasData.value) return
    if (runId.value || draftProjectId.value) backToBrowser()
    onTab('todo')
    closeTodoEditor()
    closeTodoDetail()
    focusOpenWait = target.todoId ? { todoId: target.todoId, todos: data.state.todos } : null
    loadTodoTab()
  },
)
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
  moreOpen.value = false
  pickerOpen.value = false
  newSessionPickerOpen.value = false
  if (next !== tab.value) {
    data.clearError()
    prs.clearError()
    mentions.clearError()
    slack.clearError()
  }
  // Leaving the tab, or tapping Setting again, lands back on its menu.
  settingsPage.value = null
  tab.value = next
  // The run browser keeps its own project while a run is open; a tab switch
  // brings it back to the shared scope.
  if (next === 'runs') browserProjectId.value = projectScope.value
  noteEditorOpen.value = false
  closeNoteDetail()
  closeTodoDetail()
  if (next === 'inbox') loadHome()
  else if (next === 'runs') refreshRuns()
  else if (next === 'pr') {
    // Live statuses of the review sessions come from the run list.
    refreshRuns()
    prs.load()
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

// ── tab header ──────────────────────────────────────────────────────────────
// One header for every tab: title and connection state; on Sessions / Todo /
// Notes and the Setting project screens the title also names the project and
// opens the project picker. A Setting screen adds Back to its menu.
const TAB_TITLES: Record<ControllerTab, string> = {
  inbox: 'controller.inbox.title',
  runs: 'controller.browser.title',
  pr: 'controller.prs.title',
  todo: 'controller.todo.title',
  note: 'controller.notes.title',
  project: 'controller.projectToggles.title',
  radar: 'controller.radar.title',
  mentions: 'controller.mentions.title',
  slack: 'controller.slack.title',
  processes: 'controllerC3C5.processes.title',
}
const SETTINGS_TITLES: Record<SettingsPage, string> = {
  mcp: 'controller.projectToggles.mcp',
  skill: 'controller.projectToggles.skills',
  rule: 'controller.projectToggles.rules',
  server: 'controller.projectToggles.servers',
  account: 'controller.projectToggles.accounts',
  theme: 'controller.theme.title',
  push: 'controller.push.title',
  focus: 'controller.focus.settings.title',
}

/** The Setting screen open over its menu (null = the menu). */
const settingsPage = ref<SettingsPage | null>(null)
const onSettingsPage = computed(() => tab.value === 'project' && settingsPage.value !== null)
const tabTitle = computed(() =>
  t(onSettingsPage.value ? SETTINGS_TITLES[settingsPage.value!] : TAB_TITLES[tab.value]),
)
function openSettingsPage(page: SettingsPage): void {
  data.clearError()
  settingsPage.value = page
  navPush('settings-page')
}

// The Setting screens follow the shared scope (or, on "all", the most
// recently used project): fetch its switches when they are not in.
watch(
  () => [tab.value === 'project' && hasData.value, settingsProjectId.value] as const,
  ([on, pid]) => {
    if (!on || !pid) return
    if (toggleProjectId.value !== pid || data.state.toggles?.project_id !== pid) selectToggleProject(pid)
  },
  { immediate: true },
)

/** Pick the shared project (null = all) and apply it to the open tab. */
function setScope(id: string | null): void {
  storedScope.value = id
  writeStored(SCOPE_KEY, id)
  if (id) {
    recentProjects.value = rememberProject(recentProjects.value, id)
    writeStored(RECENT_KEY, recentProjects.value)
  }
  if (tab.value === 'runs') browserProjectId.value = id
  else if (tab.value === 'note' && hasData.value) data.loadNotes(id, data.state.noteFilter.query)
}
function onPickProject(id: string | null): void {
  pickerOpen.value = false
  setScope(id)
}

/** The project the header names (each tab's own view of the scope). */
const headerProjectId = computed<string | null>(() => {
  if (tab.value === 'runs') return browserProjectId.value
  if (tab.value === 'project') return settingsProjectId.value
  return projectScope.value
})
/** The header's project label, or undefined where the screen has no project. */
const headerScope = computed<string | undefined>(() => {
  if (tab.value === 'inbox') return undefined
  // These screens are not filtered by project: no picker.
  if (['mentions', 'processes', 'radar'].includes(tab.value)) return undefined
  if (tab.value !== 'runs' && tab.value !== 'pr' && tab.value !== 'slack' && !hasData.value) return undefined
  if (tab.value === 'project' && !isToggleGroup(settingsPage.value)) return undefined
  const id = headerProjectId.value
  return (id && store.state.projectList.find((p) => p.id === id)?.name) || t('controller.data.allProjects')
})

/** Setting → Refresh: re-fetch everything every tab shows. */
function refreshAll(): void {
  syncInbox()
  refreshRuns()
  if (hasPr.value) prs.reload()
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

// Each time the Host accepts the session (first pairing AND every reconnect —
// `auth` stays `authenticated` across a re-dial, so it cannot be the trigger)
// the connection bumps `authEpoch`. The Host has just reset its subscriptions
// to the link's run, so:
// - land on the link's run on the first pairing, or re-open the run on screen
//   (re-subscribe + history replay, rebuilt in place) so it keeps streaming;
// - re-pull everything the other tabs show: prompts that fired while the
//   socket was down never arrived, and ones this device holds may have been
//   answered at the desktop meanwhile.
watch(
  () => [conn.value, conn.value?.state.authEpoch.value ?? 0] as const,
  ([c, epoch]) => {
    if (!c || !epoch || !link.value) return
    const plan = planReauth({
      activeRunId: store.state.activeRunId,
      linkRunId: link.value.run_id,
      landOnLinkRun,
    })
    landOnLinkRun = false
    // A notification tap opened a new window with ?run=<id>: land there once,
    // as a tap in the list would (a Back layer, paged history).
    const brid = bootRunId
    bootRunId = null
    if (brid) {
      openRun(brid)
    } else {
      if (plan.show) store.setActiveRun(plan.show)
      if (plan.reopen) {
        store.clearAttention(plan.reopen)
        c.openRun(plan.reopen, store.historyQuery(plan.reopen))
      }
    }
    syncInbox()
    if (hasData.value) data.reload()
    if (hasPr.value) prs.reload()
    if (hasConductorWorkers.value) conductors.reload()
    // The badges need their lists whichever tab is on screen.
    loadBadges()
    if (hasPush.value) {
      void push.refresh()
      // A "back on screen" sent while the socket was dying never arrived.
      if (document.visibilityState === 'visible') push.setVisible(true)
    }
    // B6: send what was queued while the connection was down, once the fresh
    // run list (asked for by syncInbox above) says which runs still exist.
    outboxAwaitingRunList = true
    outboxPaused.clear()
    outboxStarted.clear()
  },
)

// The Host dropped live events (bus lag): backfill the run on screen.
watch(
  () => conn.value?.state.streamGaps.value ?? 0,
  (gaps) => {
    if (!gaps || !link.value) return
    const id = gapBackfillRun(store.state.activeRunId, link.value.run_id)
    conn.value?.sendCommand(requestHistoryCmd(id, store.historyQuery(id)))
  },
)
const entries = computed(() => runView.value?.entries ?? [])
// A7: True while a run is open but its history replay hasn't finished yet.
const historyLoading = computed(() => !!runId.value && !runView.value?.historyDone && !entries.value.length)
// Usage / context metrics derived from the stream (desktop parity).
const contextTokens = computed(() => runView.value?.contextTokens ?? 0)
// `system.init` drops the `[1m]` suffix; re-attach it from the mirrored composer
// selection so 1M runs resolve to the 1M context limit rather than 200K.
const contextModel = computed(() =>
  mergeContextModel(runView.value?.model ?? null, store.state.runMeta.model),
)

// C5: Background Processes state.
const processList = computed<RemoteProcEntry[]>(() => store.state.processList)
const procCpuHistory = computed<number[]>(() => store.state.procCpuHistory)
const procRssHistory = computed<number[]>(() => store.state.procRssHistory)
const killing = ref<Set<string>>(new Set())
const killingPids = ref<Set<number>>(new Set())
const killError = ref<string | null>(null)
const cleaningUp = ref(false)

function loadProcesses(): void {
  conn.value?.sendCommand(listProcessesCmd())
}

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

// Clear the running flag when the run reports a terminal status.
watch(
  () => (runId.value ? store.state.runs[runId.value]?.status : null),
  (s) => {
    if (s === 'running') running.value = true
    else if (s && ['done', 'cancelled', 'failed', 'completed', 'error', 'fetched'].includes(s)) {
      running.value = false
    }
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
})

// ── composer / permission wiring ────────────────────────────────────────────
function warnNotSent(): void {
  store.state.notice = t('controller.app.notConnected')
}

function onSend(turn: ComposerTurn): void {
  const id = runId.value
  if (!id) {
    if (draftProjectId.value) sendNewSession(draftProjectId.value, turn)
    return
  }
  // B6: If the connection isn't active, queue the message in the outbox instead
  // of showing an error. It will be auto-sent on reconnect.
  if (!conn.value?.isActive) {
    outboxModule.enqueue({ runId: id, text: turn.text, mentions: turn.mentions, attachments: turn.attachments })
    syncOutbox()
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
      engine: engine.value,
      model: model.value,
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
function syncOutbox(): void {
  outboxEntries.value = outboxModule.peek().map((e) => ({ ...e }))
}
/** Queued messages are only ever shown in the run they were typed in. */
const runOutbox = computed(() => (runId.value ? outboxEntries.value.filter((e) => e.runId === runId.value) : []))

// After a reconnect, wait for a fresh run list before judging which queued
// runs still exist; a run that went away keeps its messages, never re-targeted.
let outboxAwaitingRunList = true
// How long to wait before re-asking about a message the Host still delivers.
const OUTBOX_IN_FLIGHT_RETRY_MS = 1500
// Runs whose send was refused this connection: retried after the next reconnect.
const outboxPaused = new Set<string>()
// Runs a queued turn already (re)started this connection: the rest of their
// queue goes in as chat messages.
const outboxStarted = new Set<string>()

function outboxRunKnown(id: string): boolean {
  return store.state.runList.some((r) => r.id === id) || id in conductors.state.parentOf
}

/** Send what the outbox holds: per run, in order, one at a time — each waits
 * for the previous one's ack. The run on screen waits for its (B5) history
 * catch-up first so the echo lands after what the Host already has. */
function pumpOutbox(): void {
  if (!conn.value?.isActive || outboxAwaitingRunList || outboxModule.size() === 0) return
  const orphaned = outboxModule.reconcile(outboxRunKnown)
  if (orphaned) store.state.notice = t('controller.composer.outboxOrphaned', orphaned)
  for (const id of outboxModule.runIds()) {
    if (outboxPaused.has(id)) continue
    if (id === runId.value && !runView.value?.historyDone) continue
    const entry = outboxModule.next(id)
    if (entry) sendOutboxEntry(entry)
  }
  syncOutbox()
}

function sendOutboxEntry(entry: OutboxEntry): void {
  const id = entry.runId
  const isRunning =
    outboxStarted.has(id) ||
    (id === runId.value ? running.value : runIsRunning(store.state.runList.find((r) => r.id === id) ?? { status: '' }))
  const cmd = {
    ...sendTurnCmd(
      id,
      {
        text: entry.text,
        engine: id === runId.value ? engine.value : undefined,
        model: id === runId.value ? model.value : undefined,
        permissionMode: id === runId.value ? permissionMode.value : undefined,
        mentions: entry.mentions,
        attachments: entry.attachments,
      },
      isRunning,
    ),
    client_msg_id: entry.id,
  }
  outboxModule.markSending(entry.id)
  const sent = conn.value?.sendCommand(cmd, (accepted, reason) => {
    if (!accepted) {
      outboxModule.requeue(entry.id)
      if (reason === 'in_flight') {
        // An earlier send of it is still being delivered: ask again shortly
        // (it then acks as delivered, or runs if that one failed).
        setTimeout(pumpOutbox, OUTBOX_IN_FLIGHT_RETRY_MS)
      } else if (reason !== 'connection_lost' && reason !== 'disconnected') {
        outboxPaused.add(id)
        store.state.notice = reason ? friendlyNotice(reason) : t('controller.app.hostRejected')
      }
      syncOutbox()
      return
    }
    outboxStarted.add(id)
    // A duplicate was delivered before its ack got lost: the Host already has it
    // (and the history catch-up shows it), so no second echo.
    if (outboxModule.delivered(entry.id) && reason !== 'duplicate_request' && store.state.runs[id]) {
      store.pushUser(
        id,
        entry.text,
        entry.attachments.map((a) => ({ media_type: a.mime, data: a.data_base64 })),
      )
      if (id === runId.value) running.value = true
    }
    pumpOutbox()
  })
  if (!sent) outboxModule.requeue(entry.id)
}

function onCancelOutbox(id: string): void {
  outboxModule.cancel(id)
  syncOutbox()
}

watch(
  () => store.state.runList,
  () => {
    outboxAwaitingRunList = false
    pumpOutbox()
  },
)
watch(() => [runView.value?.historyDone, conductors.state.parentOf] as const, () => pumpOutbox())

/** First turn of a new session: the Host creates the run, subscribes us to it
 * and returns its id, then we switch the view onto it. */
function sendNewSession(projectId: string, turn: ComposerTurn): void {
  const cmd = newSessionCmd(projectId, {
    text: turn.text,
    engine: engine.value,
    model: model.value,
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
let savedScroll: { tab: ControllerTab; tops: [number, number][] } | null = null
watch(shellShown, (shown) => {
  if (!shown) {
    // Before the shell unmounts (a pre-flush watcher): its DOM is still here.
    const root = shellBody.value
    if (!root) return
    const tops: [number, number][] = []
    root.querySelectorAll<HTMLElement>('*').forEach((el, i) => {
      if (el.scrollTop > 0) tops.push([i, el.scrollTop])
    })
    savedScroll = { tab: tab.value, tops }
    return
  }
  const saved = savedScroll
  savedScroll = null
  if (!saved || saved.tab !== tab.value || !saved.tops.length) return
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
    :default-project-id="data.state.noteFilter.projectId ?? ''"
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
    :default-project-id="todoProjectId"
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
    v-else-if="!runId && !draftProjectId && tab === 'project' && settingsPage === 'focus'"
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
    :scope-project-id="projectScope"
    :can-act="hasSlackActions"
    @back="slack.back()"
    @open-run="onSlackOpenRun"
  />

  <div v-else-if="!runId && !draftProjectId" class="app-shell flex h-dvh min-h-0 flex-col bg-background text-foreground">
    <ControllerHeader :title="tabTitle" :scope="headerScope" @pick-scope="openPicker">
      <template v-if="onSettingsPage" #leading>
        <HeaderButton class="-ml-1.5" :label="t('controller.data.back')" @click="settingsPage = null">
          <ChevronLeft class="h-4 w-4" :stroke-width="2" />
        </HeaderButton>
      </template>
      <HeaderButton
        v-if="tab === 'slack' && hasSlackActions"
        :label="t('controller.slack.add.button')"
        @click="slack.clearError(); slackAddOpen = true"
      >
        <Plus class="h-5 w-5" :stroke-width="2" />
      </HeaderButton>
      <HeaderButton
        v-if="tab === 'pr' || tab === 'mentions'"
        :label="t(tab === 'pr' ? 'controller.prs.refresh' : 'controller.mentions.refresh')"
        :disabled="tab === 'pr' ? prs.state.refreshing : mentions.state.refreshing"
        @click="tab === 'pr' ? prs.refresh() : mentions.refresh()"
      >
        <RefreshCw
          class="h-4 w-4"
          :class="(tab === 'pr' ? prs.state.refreshing : mentions.state.refreshing) && 'animate-spin'"
          :stroke-width="2"
        />
      </HeaderButton>
      <!-- P17a: list tabs only (the first tab has its card, a session its status line). -->
      <QuotaIndicator v-if="tab !== 'inbox' && tab !== 'project'" />
      <template #badge>
        <ConnectionBadge :status="status" :live="live" :status-label="browserStatusLabel" :host-fingerprint="hostFp" />
      </template>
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
        @new-session="openNewSessionPicker"
        @clear-error="data.clearError()"
      >
        <template v-if="quota.hasData.value" #quota>
          <QuotaCompactCard :accounts="quota.accounts.value" @open="quota.sheetOpen.value = true" />
        </template>
      </HomeDashboardView>
      <RunBrowserView
        v-else-if="tab === 'runs'"
        :status="status"
        :runs="store.state.runList"
        :projects="store.state.projectList"
        :pending-run-ids="Object.keys(store.state.pendingByRun)"
        :attention-run-ids="attentionRunIds"
        :selected-project-id="browserProjectId"
        @update:selected-project-id="setScope"
        :has-run-actions="hasRunActions"
        @open="openRun"
        @new-session="startNewSession"
        @run-rename="onRunRename"
        @run-toggle-pin="onRunTogglePin"
        @run-mark-unread="onRunMarkUnread"
        @run-rerun="onRunRerun"
        @run-delete="onRunDelete"
      />
      <PrInboxView
        v-else-if="tab === 'pr'"
        :items="prs.state.items"
        :runs="store.state.runList"
        :project-id="projectScope"
        :refreshing="prs.state.refreshing"
        :fetched-at="prs.state.fetchedAt"
        :failed-accounts="prs.state.failedAccounts"
        :fetch-error="prs.state.fetchError"
        :failed="prs.state.loadFailed"
        :busy="prs.state.busy"
        :error="prs.state.error"
        @retry="prs.load()"
        @review="(key) => onPrReview(key, false)"
        @review-again="(key) => onPrReview(key, true)"
        @open="openRun"
        @clear-error="prs.clearError()"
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
        :project-id="projectScope"
        :failed="slack.state.loadFailed"
        :error="slackAddOpen ? null : slack.state.error"
        @open="(id) => slack.get(id)"
        @retry="slack.load()"
        @clear-error="slack.clearError()"
      />
      <TodoView
        v-else-if="tab === 'todo'"
        v-model:project-id="todoProjectId"
        v-model:filter="todoFilter"
        v-model:query="todoQuery"
        :todos="data.state.todos"
        :projects="store.state.projectList"
        :error="data.state.error"
        :failed="data.state.failed.todos"
        :tick-request="todoTick"
        @open="openTodoDetail"
        @create="openTodoEditor(null)"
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
        :project-id="projectScope"
        :query="data.state.noteFilter.query"
        :error="data.state.error"
        :failed="data.state.failed.notes"
        @filter="(p, q) => data.loadNotes(p, q)"
        @open="openNoteDetail"
        @new="openNoteEditor(true)"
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
        @refresh="loadProcesses()"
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
        @refresh="loadRadar"
        @retry="loadRadar"
        @create-todo="radarCreateTodo"
      />
      <SettingsMenuView
        v-else-if="settingsPage === null"
        :projects="hasData ? store.state.projectList : []"
        :project-id="settingsProjectId"
        :toggles="data.state.toggles"
        :push-on="hasPush ? pushOn : null"
        :focus="hasFocus && hasData"
        @open="openSettingsPage"
        @pick-project="openPicker"
        @refresh="refreshAll"
        @disconnect="disconnect"
      />
      <ThemeSettingsView v-else-if="settingsPage === 'theme'" />
      <PushSettingsView v-else-if="settingsPage === 'push'" :push="push" />
      <!-- 'focus' is its own full-height screen (above). -->
      <ProjectTogglesView
        v-else-if="settingsPage !== 'focus'"
        :group="settingsPage"
        :projects="store.state.projectList"
        :toggles="data.state.toggles"
        :project-id="toggleProjectId"
        :error="data.state.error"
        :failed="data.state.failed.toggles"
        @select="selectToggleProject"
        @set="data.setToggle"
        @clear-error="data.clearError()"
      />
      <SlackAddThreadSheet
        v-if="slackAddOpen && tab === 'slack'"
        :slack="slack"
        :project-id="projectScope"
        :project-name="store.state.projectList.find((p) => p.id === projectScope)?.name ?? null"
        @added="onSlackAdded"
        @close="slackAddOpen = false"
      />
      <ProjectPickerSheet
        v-if="pickerOpen"
        :projects="store.state.projectList"
        :selected="headerProjectId"
        :allow-all="tab !== 'project'"
        :recent="recentProjects"
        @pick="onPickProject"
        @close="pickerOpen = false"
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
      <!-- C1: More sheet -->
      <MoreSheet
        v-if="moreOpen"
        :has-data="hasData"
        :overdue-count="overdueBadgeCount"
        :extra-entries="moreExtraEntries.length ? moreExtraEntries : undefined"
        @navigate="onMoreNavigate"
        @close="closeMoreSheet"
      />
      <!-- A2: Global toast host (every tab), floating above the tab bar -->
      <GlobalToast :notice="store.state.notice" @clear="store.clearNotice()" />
    </div>
    <BottomTabBar
      :tab="tab"
      :inbox-count="inboxCount"
      :hidden="hiddenTabs"
      :more-open="moreOpen"
      :pr-count="prBadgeCount"
      :mention-count="mentionBadgeCount"
      @update:tab="onTab"
      @open-more="openMoreSheet"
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
    :running="running"
    :pending="pending"
    :pending-elsewhere="pendingElsewhere"
    :attention="activeRunAttention"
    :render-text="renderText"
    :slash-commands="store.state.slashCommands"
    :saved-prompts="store.state.savedPrompts"
    :project-files="store.state.projectFiles"
    :discovered-models="store.state.discoveredModels"
    :claude-account-choices="store.state.claudeAccountChoices"
    :claude-account-id="store.state.runMeta.claudeAccountId"
    :engine="engine"
    :model="model"
    :permission-mode="permissionMode"
    :sending="sending"
    :context-tokens="contextTokens"
    :context-model="contextModel"
    :history-loading="historyLoading"
    :outbox-entries="runOutbox"
    @send="onSend"
    @cancel="onCancel"
    @stop-attention="onStopAttention"
    @decide="onDecide"
    @answer="onAnswer"
    @back="onSessionBackButton"
    @open-inbox="openInbox"
    @clear-notice="store.clearNotice()"
    @cancel-outbox="onCancelOutbox"
    @update:engine="onEngine"
    @update:model="onModel"
    @update:permission-mode="onPermissionMode"
    @update:claude-account-id="onClaudeAccount"
    :has-handoff="hasHandoff"
    @request-files="onRequestFiles"
    @request-saved-prompts="onRequestSavedPrompts"
    @load-older="loadOlder"
    @run-rename="onRunRename"
    @run-toggle-pin="onRunTogglePin"
    @run-mark-unread="onRunMarkUnread"
    @run-rerun="onRunRerun"
    @run-delete="onRunDelete"
    @handoff="onHandoff"
  >
    <!-- P2: the quota mini pill on the status line (not in the session header). -->
    <template v-if="quota.hasData.value" #quota>
      <QuotaIndicator variant="strip" />
    </template>
  </SessionView>

  <!-- P17b: the one quota sheet, opened from any quota pill or card. -->
  <QuotaSheet />
</template>
