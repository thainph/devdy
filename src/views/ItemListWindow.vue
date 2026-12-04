<script setup lang="ts">
// THE Notes window or THE Todos window (opened via lib/itemListWindow,
// `?itemListWindow=1&kind=note|todo[&projectId=][&id=]`) — one window per kind,
// laid out like the Slack threads window:
//
//   ┌ (native OS titlebar only: "Notes: <title>" / "Todos") ────────────────┐
//   ├ sidebar: Todos 12 [3 late] [+New] [⋯]  │ detail header: title /        │
//   │ search (⌘F) with the filter menu,      │ meta · [project][Sessions] |  │
//   │ "Filtering: …" while filtering         │ (✓ Done) ✎ (⧉) ⋯              │
//   │ items grouped by project               │ body: markdown, or the inline │
//   │                                        │ editor while editing          │
//   └────────────────────────────────────────┴───────────────────────────────┘
//
// Reading and editing both happen here: ✎ edits inline, ⌘/Ctrl+Enter saves,
// Esc cancels, clicking a note's title renames it (a todo: edits). Creating
// too: "+ New" (or "New todo / note" anywhere, lib/itemWindow) shows the
// create pane in the detail area, with a draft row on top of the list. Every
// "open this note / todo" in the app lands here with `id` (or SELECT for an
// open window).
//
// Its own webview means its own store copy: ITEM_CHANGED (from a new item, the
// backend's link commands, the other windows) refetches; the MCP
// sidecar writes without events, so focusing the window reloads too.
// Sessions live in the main window: opening a linked one or starting a new one
// is a request to it (WINDOW_OPEN_RUN / WINDOW_NEW_SESSION, App.vue).
//
// `embedded`: rendered as a tab of the main window instead. The props then
// replace the URL params (kind / id / projectId) and changing `initialId` /
// `projectId` re-points it like SELECT does; it fills its parent, leaves the
// window's title, tray row, pin, close and URL alone, and uses the main
// window's ConfirmModal / ToastHost. The session requests above are global
// events, so they reach the main window's listeners from here too.
import { provideListPane } from '@/composables/useListPane'
import ListPaneButtons from '@/components/listDetail/ListPaneButtons.vue'
import { computed, nextTick, onActivated, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { emit, listen, type UnlistenFn } from '@tauri-apps/api/event'
import { getCurrentWindow } from '@tauri-apps/api/window'
import { ListTodo, StickyNote } from 'lucide-vue-next'
import { ConfirmModal, ToastHost } from '@/components/ui'
import ItemCreatePane from '@/components/items/ItemCreatePane.vue'
import { useQuickCapture } from '@/composables/useQuickCapture'
import ItemSidebar from '@/components/items/ItemSidebar.vue'
import ItemHeader from '@/components/items/ItemHeader.vue'
import ItemBody from '@/components/items/ItemBody.vue'
import { noteRow, todoRow, type ItemRow } from '@/components/items/itemRow'
import { useMarkdownLinks } from '@/composables/useMarkdownLinks'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useFloatingWindow } from '@/composables/useFloatingWindow'
import { requestDock } from '@/lib/surfaceDock'
import { useDockAll } from '@/composables/useDockAll'
import { useFocusRefresh } from '@/composables/useFocusRefresh'
import { useProjectsStore } from '@/stores/projects'
import { useNotesStore, type Note } from '@/stores/notes'
import { useTodosStore, type Todo } from '@/stores/todos'
import { errorCode } from '@/stores/slackThreads'
import {
  ITEM_CHANGED,
  ITEM_CREATE_REQUEST,
  ITEM_LIST_READY,
  type ItemCreateRequest,
  type ItemKind,
  type ItemListReady,
} from '@/lib/itemWindow'
import { itemListSelectEvent, type ItemListSelect } from '@/lib/itemListWindow'
import {
  WINDOW_NEW_SESSION,
  WINDOW_OPEN_RUN,
  linkReference,
  listTargetRuns,
  unlinkTargetRun,
  type SessionLink,
  type WindowNewSession,
  type WindowOpenRun,
} from '@/lib/sessionLinks'
import { firstLine } from '@/lib/itemText'
import { projectOptions as computeProjectOptions, projectOptionsForIds } from '@/lib/projectOptions'
import { refreshTray } from '@/lib/tray'
import { secretNoteFromNote, vaultError } from '@/lib/secretVault'
import { latenessById } from '@/lib/focusRadar'
import {
  ITEM_NO_PROJECT,
  defaultItemListView,
  itemStatusCounts,
  matchesItemView,
  parseItemListDisplay,
  type ItemListView,
  type RadarById,
} from '@/lib/itemListView'
import { formatDate, ymdToDate } from '@/lib/dateValue'
import { useFocusStore } from '@/stores/focus'
import FocusAiDialogs from '@/components/focus/FocusAiDialogs.vue'
import { useFocusAiActions } from '@/components/focus/useFocusAiActions'
import { openSecretNotesWindow } from '@/lib/secretNotesWindow'

const props = defineProps<{
  /** A tab of the main window, not its own OS window. */
  embedded?: boolean
  /** Overrides the URL's `kind`; fixed for the view's lifetime (key the host by it). */
  kind?: ItemKind
  /** Item to select (overrides the URL's `id`); a new value selects that item. */
  initialId?: string | null
  /** Project scope (overrides the URL's `projectId`); a new value re-points it. */
  projectId?: string | null
}>()

const { t, locale } = useI18n()
const { toast } = useToast()
const { confirm } = useConfirm()
const notes = useNotesStore()
const todos = useTodosStore()
const projects = useProjectsStore()
// Embedded, the window is the main one: never float / pin it.
const { pinned, togglePin } = props.embedded ? { pinned: ref(false), togglePin: () => {} } : useFloatingWindow()

const params = new URLSearchParams(window.location.search)
/** The kind this window shows — fixed for its lifetime (one window per kind). */
const kind: ItemKind = props.kind ?? (params.get('kind') === 'note' ? 'note' : 'todo')
// The list column hides per screen (⌘B) and with Focus (⌘.).
provideListPane(kind === 'note' ? 'notes' : 'todos', { autoHide: true })
const initialId = props.initialId !== undefined ? props.initialId : params.get('id') || null
/** The project the window was opened from: the default filter and "+ New" project. */
const contextProjectId = ref<string | null>(
  props.projectId !== undefined ? props.projectId : params.get('projectId') || null,
)
/** "Make secret": into the vault, its own window. */
const canSecret = kind === 'note'

// ── Sidebar: search + the filter menu's view (all client-side) ─────────────

const search = ref('')
// The display part (sort, grouping, show done) is remembered per kind; the
// project starts at the one the window was opened from.
const VIEW_KEY = `items.${kind}.view`
function loadDisplay() {
  try {
    return parseItemListDisplay(kind, JSON.parse(localStorage.getItem(VIEW_KEY) ?? 'null'))
  } catch {
    return parseItemListDisplay(kind, null)
  }
}
const view = ref<ItemListView>({
  ...defaultItemListView(kind),
  ...loadDisplay(),
  project: contextProjectId.value ?? '',
})
watch(
  () => [view.value.sort, view.value.grouped, view.value.showDone] as const,
  ([sort, grouped, showDone]) => {
    try {
      localStorage.setItem(VIEW_KEY, JSON.stringify({ sort, grouped, showDone }))
    } catch {
      /* storage unavailable */
    }
  },
)

const loadError = computed(() => (kind === 'note' ? notes.error : todos.error))

// ── Todos: lateness (lib/focusRadar) from the Focus board ───────────────────
// The board carries what the plain todo list lacks (status, due time, the
// effective due moment); it stays live through `focus:changed` / `item:changed`.
const focus = useFocusStore()
const lateness = computed(() => (kind === 'todo' && focus.loaded ? latenessById(focus.items, focus.now) : null))
/** Lateness status by todo id, for the status filter and its counts. */
const radar = computed<RadarById | null>(() => {
  const late = lateness.value
  if (!late) return null
  return Object.fromEntries(Object.entries(late).map(([id, item]) => [id, item.radar]))
})

const allRows = computed<ItemRow[]>(() =>
  kind === 'note' ? notes.notes.map(noteRow) : todos.todos.map(todoRow),
)

function matchesFilters(row: ItemRow): boolean {
  return matchesItemView(kind, row, view.value, radar.value)
}

/** The filter menu's status counts: the project in scope, before the status filter. */
const statusCounts = computed(() => itemStatusCounts(kind, allRows.value, view.value, radar.value))

const visibleRows = computed(() => {
  const q = search.value.trim().toLowerCase()
  return allRows.value.filter((row) => matchesFilters(row) && (!q || row.hay.includes(q)))
})

const projectNames = computed<Record<string, string>>(() =>
  Object.fromEntries(projects.projects.map((p) => [p.id, p.name])),
)

/** Projects of the filter menu: those with items, plus the one filtered on. */
const projectOptions = computed(() => {
  const ids = new Set<string>()
  for (const row of allRows.value) if (row.projectId) ids.add(row.projectId)
  if (view.value.project && view.value.project !== ITEM_NO_PROJECT) ids.add(view.value.project)
  return projectOptionsForIds(ids, (id) => projectNames.value[id])
})

const emptyStore = computed(() => allRows.value.length === 0)

/** All projects for the detail header's project picker. */
const allProjectOptions = computed(() => computeProjectOptions(projects.projects))

// ── Selection ───────────────────────────────────────────────────────────────

const selectedId = ref<string | null>(null)
const item = computed<Note | Todo | null>(() => {
  const id = selectedId.value
  if (!id) return null
  return kind === 'note'
    ? notes.notes.find((n) => n.id === id) ?? null
    : todos.todos.find((x) => x.id === id) ?? null
})

const { onLinkClick } = useMarkdownLinks(() => item.value?.project_id)

/** Save callback for ItemBody. */
async function itemSaveFn(title: string, content: string): Promise<string | null> {
  const it = item.value
  if (!it) return 'no item'
  if (kind === 'note') {
    notes.error = null
    try {
      await notes.update(it.id, title, content)
      return notes.error
    } catch (e) {
      return String(e)
    }
  } else {
    todos.error = null
    try {
      await todos.update(it.id, content)
      return todos.error
    } catch (e) {
      return String(e)
    }
  }
}

/** Sessions linked to the selected item. */
const links = ref<SessionLink[]>([])
let linksSeq = 0
async function loadLinks() {
  const id = selectedId.value
  const seq = ++linksSeq
  if (!id) {
    links.value = []
    return
  }
  try {
    const list = await listTargetRuns({ kind, id })
    if (seq === linksSeq) links.value = list
  } catch {
    /* an extra: keep what is shown */
  }
}

const editing = ref(false)
const renaming = ref(false)
const bodyRef = ref<InstanceType<typeof ItemBody> | null>(null)

/** Leaving unsaved edits takes a confirm; true = go ahead. */
async function confirmDiscard(): Promise<boolean> {
  if (!editing.value || !bodyRef.value?.dirty) return true
  return confirm({
    title: t('item.confirm.discardTitle'),
    message: t('item.confirm.discardMessage'),
    confirmLabel: t('item.confirm.discard'),
  })
}

async function select(id: string | null) {
  // Picking a row leaves the new-item form; its draft stays for next time.
  creating.value = false
  if (id === selectedId.value) return
  if (!(await confirmDiscard())) return
  editing.value = false
  renaming.value = false
  selectedId.value = id
  if (id && !visibleRows.value.some((r) => r.id === id)) revealRow(id)
  links.value = []
  void loadLinks()
}

/** Make a row visible under the filters (an item opened from elsewhere). */
function revealRow(id: string) {
  const row = allRows.value.find((r) => r.id === id)
  if (!row) return
  search.value = ''
  if (!matchesFilters(row)) {
    view.value = { ...view.value, status: '', project: '', showDone: view.value.showDone || row.done }
  }
}

// The URL follows the selection, so a reload reopens it (not the main
// window's URL: that one is the router's).
watch(selectedId, (id) => {
  if (props.embedded) return
  const url = new URL(window.location.href)
  if (id) url.searchParams.set('id', id)
  else url.searchParams.delete('id')
  window.history.replaceState(null, '', url.toString())
})

// The selected item vanished (deleted here, elsewhere or by the AI). An
// unsaved draft is not dropped silently: it goes to the clipboard.
watch(item, (now, before) => {
  if (!now && before && selectedId.value) {
    if (editing.value && bodyRef.value?.dirty) void rescueDraft(bodyRef.value.draftText())
    editing.value = false
    selectedId.value = visibleRows.value[0]?.id ?? null
    void loadLinks()
  }
})

async function rescueDraft(text: string) {
  try {
    await navigator.clipboard.writeText(text)
    toast.info(kind === 'note' ? t('item.deletedNoteDraftCopied') : t('item.deletedTodoDraftCopied'))
  } catch {
    toast.error(kind === 'note' ? t('item.deletedNoteDraftLost') : t('item.deletedTodoDraftLost'))
  }
}

// ── Writes ──────────────────────────────────────────────────────────────────

/** Tell the other webviews (other windows, the main window's picker / menus). */
function announce() {
  emit(ITEM_CHANGED, { kind }).catch(() => {})
}

function startEdit() {
  if (!item.value) return
  renaming.value = false
  editing.value = true
}

// Esc / Cancel: a stray Esc must not silently drop a hand-written draft.
async function cancelEdit() {
  if (!(await confirmDiscard())) return
  editing.value = false
}

function onSaved() {
  editing.value = false
  announce()
}

function startRename() {
  if (!item.value) return
  if (kind === 'note') renaming.value = true
  else startEdit()
}

async function commitRename(title: string) {
  renaming.value = false
  const n = item.value as Note | null
  if (!n || !title || title === n.title) return
  await notes.update(n.id, title, n.content)
  announce()
}

async function setProject(next: string | null) {
  const it = item.value
  if (!it || next === it.project_id) return
  if (kind === 'note') await notes.setProject(it.id, next)
  else {
    try {
      await todos.setProject(it.id, next)
    } catch (e) {
      toast.error(String(e).startsWith('todo_busy') ? t('item.moveBusy') : String(e))
      return
    }
  }
  announce()
}

async function setDueDate(next: string | null) {
  const it = item.value as Todo | null
  if (kind !== 'todo' || !it || next === it.due_date) return
  await todos.setDueDate(it.id, next)
  announce()
}

// "Start with AI" (todos): a session working on the todo, like the old Focus board.
const ai = useFocusAiActions()
function startWithAi() {
  const it = item.value
  const focusTodo = it ? focus.items.find((x) => x.todo.id === it.id)?.todo : null
  if (focusTodo) void ai.startWithAi(focusTodo)
}

async function toggleDone(id: string) {
  if (kind !== 'todo') return
  await todos.toggle(id)
  announce()
}

async function remove() {
  const it = item.value
  if (!it) return
  const isNote = kind === 'note'
  const ok = await confirm({
    title: isNote ? t('item.confirm.deleteNoteTitle') : t('item.confirm.deleteTodoTitle'),
    message: isNote ? t('item.confirm.deleteNoteMessage') : t('item.confirm.deleteTodoMessage'),
    confirmLabel: t('common.delete'),
  })
  if (!ok) return
  // The next row takes the selection.
  const rows = visibleRows.value
  const i = rows.findIndex((r) => r.id === it.id)
  const next = rows[i + 1]?.id ?? rows[i - 1]?.id ?? null
  editing.value = false
  if (isNote) await notes.remove(it.id)
  else await todos.remove(it.id)
  selectedId.value = next
  void loadLinks()
  announce()
}

/**
 * Delete a folder as the sidebar shows it: the items of the project (null =
 * "No project") that pass the current filters and search — hidden ones stay.
 */
async function removeGroup(projectId: string | null, label: string) {
  const ids = visibleRows.value.filter((r) => (r.projectId ?? null) === projectId).map((r) => r.id)
  if (!ids.length) return
  const isNote = kind === 'note'
  const ok = await confirm({
    title: isNote ? t('item.confirm.deleteNoteFolderTitle') : t('item.confirm.deleteTodoFolderTitle'),
    message: isNote
      ? t('item.confirm.deleteNoteFolderMessage', { n: ids.length, folder: label }, ids.length)
      : t('item.confirm.deleteTodoFolderMessage', { n: ids.length, folder: label }, ids.length),
    confirmLabel: t('common.delete'),
    variant: 'destructive',
  })
  if (!ok) return
  const gone = new Set(ids)
  if (selectedId.value && gone.has(selectedId.value)) {
    // The open item goes too: its unsaved draft is dropped with it (confirmed above).
    editing.value = false
    renaming.value = false
    selectedId.value = visibleRows.value.find((r) => !gone.has(r.id))?.id ?? null
    void loadLinks()
  }
  const store = isNote ? notes : todos
  store.error = null
  if (isNote) await notes.removeMany(ids)
  else await todos.removeMany(ids)
  if (store.error) toast.error(t('item.deleteFolderFailed', { error: store.error }))
  else toast.success(t('item.folderDeleted', { n: ids.length }, ids.length))
  announce()
}

/** Move the selected note into the vault (the vault must be unlocked), then show it there. */
async function makeSecret() {
  const it = item.value
  if (!it || kind !== 'note') return
  const ok = await confirm({
    title: t('secretNotes.makeSecret.title'),
    message: t('secretNotes.makeSecret.message'),
    confirmLabel: t('secretNotes.makeSecret.confirm'),
  })
  if (!ok) return
  try {
    const moved = await secretNoteFromNote(it.id)
    editing.value = false
    await notes.fetchNotes()
    toast.success(t('secretNotes.makeSecret.done'))
    void openSecretNotesWindow({ id: moved.id })
  } catch (e) {
    const { code } = vaultError(e)
    if (code === 'vault_locked' || code === 'vault_missing') {
      void openSecretNotesWindow({ projectId: it.project_id })
      toast.info(t(`secretNotes.makeSecret.${code === 'vault_locked' ? 'needUnlock' : 'needVault'}`))
    } else {
      toast.error(code ? t(`secretNotes.errors.${code}`) : String(e))
    }
  }
}

const copiedId = ref(false)
async function copyId() {
  const id = selectedId.value
  if (!id) return
  try {
    await navigator.clipboard.writeText(id)
    copiedId.value = true
    setTimeout(() => (copiedId.value = false), 1500)
    toast.success(t('item.idCopied'))
  } catch {
    /* clipboard unavailable */
  }
}

// ── New item ────────────────────────────────────────────────────────────────
// "+ New" here, or "New todo / note" anywhere in the app (lib/itemWindow), shows
// the capture form in the detail pane; once saved, the new item opens there.

const capture = useQuickCapture()
const creating = ref(false)
const createFormRef = ref<InstanceType<typeof ItemCreatePane> | null>(null)
const placement = props.embedded ? 'tab' : 'window'
let lastRequestId: string | null = null

async function startCreate(context: { projectId: string | null; runId: string | null }, prefill?: ItemCreateRequest['prefill']) {
  if (editing.value && !(await confirmDiscard())) return
  editing.value = false
  renaming.value = false
  // The capture draft is shared by the Todos and Notes screens of one window:
  // point it at this kind (its fields are per kind, so nothing is lost).
  capture.openCapture({ tab: kind, context })
  capture.tab.value = kind
  if (prefill) {
    capture.adoptDraft({
      noteTitle: kind === 'note' ? prefill.title : undefined,
      noteContent: kind === 'note' ? prefill.content : undefined,
      todoText: kind === 'todo' ? prefill.content : undefined,
    })
  }
  creating.value = true
  await nextTick()
  createFormRef.value?.focus()
}

function openCreate() {
  const scoped = view.value.project && view.value.project !== ITEM_NO_PROJECT ? view.value.project : null
  void startCreate({ projectId: scoped ?? contextProjectId.value, runId: null })
}

function onCreateRequest(req: ItemCreateRequest | undefined) {
  if (!req || req.kind !== kind || req.placement !== placement || req.id === lastRequestId) return
  lastRequestId = req.id
  void startCreate({ projectId: req.projectId, runId: req.runId }, req.prefill)
}

/** Saved: the new item opens — or, with "Keep adding" on, the form stays for the next one. */
async function onCreated(id: string | null, keepGoing: boolean) {
  emit(ITEM_CHANGED, { kind }).catch(() => {})
  if (keepGoing) {
    await refresh()
    return
  }
  creating.value = false
  if (id) await selectFresh(id)
}

/** The draft's row on top of the list: what is typed, its project and deadline. */
const draftRow = computed(() => {
  if (!creating.value) return null
  const title =
    kind === 'todo'
      ? firstLine(capture.todoText.value)
      : capture.noteTitle.value.trim() || firstLine(capture.noteContent.value)
  const pid = capture.projectId.value
  const parts = [pid ? projectNames.value[pid] ?? pid : t('item.noProject')]
  const due = kind === 'todo' ? ymdToDate(capture.todoMeta.value.dueDate) : null
  if (due) parts.push(formatDate(due, locale.value, { day: 'numeric', month: 'short' }))
  return { title, sub: parts.join(' · ') }
})

// Back on this tab while the form is open: the shared draft may point at the
// other kind (the Notes tab took it meanwhile).
onActivated(() => {
  if (creating.value) capture.tab.value = kind
})

// ── Linked sessions ─────────────────────────────────────────────────────────

function openRun(link: SessionLink) {
  emit(WINDOW_OPEN_RUN, { projectId: link.projectId, runId: link.runId } satisfies WindowOpenRun).catch(
    () => {},
  )
}

async function unlinkRun(link: SessionLink) {
  const id = selectedId.value
  if (!id) return
  const snapshot = links.value.slice()
  links.value = links.value.filter((l) => l.runId !== link.runId)
  try {
    await unlinkTargetRun({ kind, id }, link.runId)
  } catch (e) {
    links.value = snapshot
    toast.error(t('sessionLink.unlinkFailed', { error: errorCode(e).detail }))
  }
}

/**
 * Ask the main window for a new session in the item's project, its composer
 * prefilled with the item's reference; it links the item once the run exists.
 */
function newSession() {
  const it = item.value
  if (!it) return
  if (!it.project_id) {
    toast.info(t('item.needProject'))
    return
  }
  const n = kind === 'note' ? (it as Note) : null
  const title = n ? n.title.trim() || firstLine(n.content) || t('item.untitled') : undefined
  emit(WINDOW_NEW_SESSION, {
    projectId: it.project_id,
    text: linkReference(kind, it.id, title),
    target: { kind, id: it.id },
  } satisfies WindowNewSession).catch((e) => toast.error(String(e)))
}

// ── Reload / events ─────────────────────────────────────────────────────────

const reloading = ref(false)
async function refresh() {
  if (kind === 'note') await notes.fetchNotes()
  else await todos.fetchTodos()
}

async function reloadAll() {
  reloading.value = true
  try {
    await Promise.all([refresh(), loadLinks()])
  } finally {
    reloading.value = false
  }
}

// MCP sidecar writes (notes_* / todos_*) emit no Tauri event.
useFocusRefresh(reloadAll, { canRefresh: () => !editing.value })

let reloadTimer: ReturnType<typeof setTimeout> | null = null
function scheduleReload() {
  if (reloadTimer) clearTimeout(reloadTimer)
  reloadTimer = setTimeout(() => void reloadAll(), 250)
}

// The OS window title doubles as this window's row in the menu-bar switcher
// (lib/tray.ts): "Notes: <title>" for the open note, "Todos" for the todos.
const windowTitle = computed(() => {
  if (kind === 'todo') return t('item.navTodos')
  const n = item.value as Note | null
  const name = n ? n.title.trim() || firstLine(n.content) : ''
  return name ? t('item.notesWindowWith', { name }) : t('item.navNotes')
})
watch(
  windowTitle,
  async (value) => {
    if (props.embedded) return
    document.title = value
    try {
      await getCurrentWindow().setTitle(value)
    } catch {
      /* outside the Tauri shell */
    }
    void refreshTray()
  },
  { immediate: true },
)

let unlisten: UnlistenFn[] = []
/** The close was confirmed: let the next close request through. */
let closing = false

/**
 * Select an item asked for from elsewhere: one created a moment ago may not be
 * in this window's store yet, so refetch first.
 */
async function selectFresh(id: string) {
  if (!allRows.value.some((r) => r.id === id)) await refresh()
  await select(id)
}

/** Re-point the project scope and / or select an item (SELECT, or the host's props). */
function applySelect(p: ItemListSelect) {
  if (p.projectId !== undefined) {
    contextProjectId.value = p.projectId ?? null
    view.value = { ...view.value, project: p.projectId ?? '' }
  }
  if (p.id) void selectFresh(p.id)
}

watch(
  () => props.projectId,
  (projectId) => {
    if (projectId !== undefined) applySelect({ projectId })
  },
)
watch(
  () => props.initialId,
  (id) => {
    if (id) applySelect({ id })
  },
)

/** Pop-out → a tab of the main window, at the same item; an unsaved draft asks first. */
async function dock() {
  if (!(await confirmDiscard())) return
  closing = true
  const at: Record<string, string> = {}
  if (selectedId.value) at.id = selectedId.value
  if (contextProjectId.value) at.projectId = contextProjectId.value
  await requestDock(kind === 'note' ? 'notes' : 'todos', at)
}
useDockAll(dock, !props.embedded)

// Each listener is registered after an await: torn down at once if the view
// was unmounted meanwhile (a tab closed while it loads), instead of leaking.
let disposed = false
function keep(off: UnlistenFn) {
  if (disposed) off()
  else unlisten.push(off)
}

onMounted(async () => {
  void projects.fetchProjects()
  if (kind === 'todo') void focus.start()
  try {
    keep(
      // A write elsewhere (capture window, link commands, other windows).
      await listen<{ kind?: string }>(ITEM_CHANGED, (e) => {
        if (!e.payload?.kind || e.payload.kind === kind) scheduleReload()
      }),
    )
    keep(
      // "New todo / note" from anywhere: show the form here (lib/itemWindow).
      await listen<ItemCreateRequest>(ITEM_CREATE_REQUEST, (e) => onCreateRequest(e.payload)),
    )
    keep(
      // Reopened from the app: re-point the project scope and / or select an item.
      await listen<ItemListSelect>(itemListSelectEvent(kind), (e) => {
        if (e.payload) applySelect(e.payload)
      }),
    )
    // Closing with an unsaved draft asks first. A listener here makes the close
    // ours: unless prevented, the window is destroyed after it (app quit via
    // app.exit() is not routed through it). Embedded, the window is the main
    // one, not ours to hold open.
    if (!props.embedded) {
      keep(
        await getCurrentWindow().onCloseRequested(async (e) => {
          if (closing || !editing.value || !bodyRef.value?.dirty) return
          e.preventDefault()
          if (!(await confirmDiscard())) return
          closing = true
          await getCurrentWindow().destroy()
        }),
      )
    }
  } catch {
    /* running outside the Tauri shell */
  }
  if (disposed) return
  await refresh()
  await nextTick()
  if (disposed) return
  // A stale `id` (deleted since) falls back to the first row.
  const wanted = initialId && allRows.value.some((r) => r.id === initialId) ? initialId : null
  const first = selectedId.value ?? wanted ?? visibleRows.value[0]?.id ?? null
  // A "new item" request may have landed while loading: keep its form up.
  if (first && !creating.value) await select(first)
  // Only now can an opener's request be answered without losing the form to
  // the first-row selection above (lib/itemWindow).
  emit(ITEM_LIST_READY, { kind, placement } satisfies ItemListReady).catch(() => {})
})

onBeforeUnmount(() => {
  disposed = true
  if (kind === 'todo') focus.stop()
  if (reloadTimer) clearTimeout(reloadTimer)
  unlisten.forEach((off) => off())
  unlisten = []
})
</script>

<template>
  <!-- As a tab: no fill of its own, so the list floats on the app's background
       like the Skills / Rules list (the glass themes draw it as a pane). -->
  <div
    class="relative flex overflow-hidden text-foreground"
    :class="embedded ? 'h-full min-h-0 w-full' : 'app-shell app-window h-screen w-screen bg-background'"
  >
    <ItemSidebar
      v-model:search="search"
      v-model:view="view"
      :kind="kind"
      :rows="visibleRows"
      :empty-store="emptyStore"
      :selected-id="creating ? null : selectedId"
      :project-options="projectOptions"
      :project-names="projectNames"
      :error="loadError"
      :pinned="pinned"
      :embedded="embedded"
      :reloading="reloading"
      :lateness="lateness"
      :counts="statusCounts"
      :draft="draftRow"
      @select="select"
      @add="openCreate"
      @open-draft="createFormRef?.focus()"
      @toggle-done="toggleDone"
      @delete-group="removeGroup"
      @toggle-pin="togglePin"
      @dock="dock"
      @reload="reloadAll"
      @retry="reloadAll"
    />

    <!-- New item: laid out like an item's detail; saved, the item opens here. -->
    <ItemCreatePane
      v-if="creating"
      ref="createFormRef"
      :kind="kind"
      @saved="onCreated"
      @dismiss="creating = false"
    />

    <section v-else-if="item" class="flex min-w-0 flex-1 flex-col">
      <ItemHeader
        :kind="kind"
        :item="item"
        :links="links"
        :renaming="renaming"
        :editing="editing"
        :can-save="!!bodyRef?.canSave"
        :saving="!!bodyRef?.saving"
        :copied-id="copiedId"
        :can-make-secret="canSecret"
        :can-start-with-ai="kind === 'todo' && focus.loaded"
        :project-options="allProjectOptions"
        @start-rename="startRename"
        @commit-rename="commitRename"
        @cancel-rename="renaming = false"
        @edit="startEdit"
        @cancel-edit="cancelEdit"
        @save="bodyRef?.save()"
        @toggle-done="toggleDone(item.id)"
        @open-run="openRun"
        @unlink-run="unlinkRun"
        @new-session="newSession"
        @start-with-ai="startWithAi"
        @copy-id="copyId"
        @make-secret="makeSecret"
        @delete="remove"
        @set-project="setProject"
        @set-due-date="setDueDate"
      />
      <ItemBody
        ref="bodyRef"
        :kind="kind"
        :item="item"
        :editing="editing"
        :save-fn="itemSaveFn"
        :on-body-link-click="onLinkClick"
        @saved="onSaved"
        @cancel="cancelEdit"
      />
    </section>
    <div v-else class="relative flex min-w-0 flex-1 items-center justify-center p-6">
      <div class="absolute left-3 top-3"><ListPaneButtons mode="show" /></div>
      <div class="text-center">
        <div class="mx-auto mb-3 flex h-12 w-12 items-center justify-center rounded-xl bg-muted">
          <component
            :is="kind === 'note' ? StickyNote : ListTodo"
            class="h-6 w-6 text-muted-foreground"
            :stroke-width="1.5"
          />
        </div>
        <p class="text-xs text-muted-foreground">
          {{ kind === 'note' ? t('item.noSelectionNote') : t('item.noSelectionTodo') }}
        </p>
      </div>
    </div>

    <!-- The pop-out doesn't mount the main app's dialog/toast hosts (the main
         window has no FocusAiDialogs either). -->
    <FocusAiDialogs v-if="kind === 'todo'" />
    <template v-if="!embedded">
      <ConfirmModal />
      <ToastHost />
    </template>
  </div>
</template>
