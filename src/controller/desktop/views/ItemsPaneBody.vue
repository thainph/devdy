<script setup lang="ts">
// Body of the web Todos / Notes pane: the shared ItemSidebar / ItemHeader /
// ItemBody over the controller's dataStore, behaving like the desktop's
// ItemListWindow. Project, due date, note title and text save through
// saveTodo / saveNote; ⋯ → Delete and a folder's 🗑 delete (after a confirm);
// leaving unsaved edits (another item, Esc, delete) asks first, and an item
// deleted elsewhere while edited copies the draft to the clipboard. "+ New",
// ⌥⌘N and the palette's "New todo / note" (../itemCreate) show the shared
// create form (ItemCreatePaneView, saved through addTodo / addNote), captured
// from the session on screen when there is one. The header's Sessions menu
// lists, opens and unlinks the linked sessions and starts a new one
// (useWebLinks).
//
// Todos: lateness (lib/remoteTodoLateness, the desktop's lib/focusRadar over
// the Host's todo rows) drives the "N late" badge, the status filter, the
// urgency sort and the due chips; 🚀 Start with AI opens a session on the todo
// (host feature `focus_ai`). Notes: the search also matches the full
// body (`note_search`; the list carries previews). A relative link in a body
// opens the file viewer on the item's project (host feature `items_v2`).
//
// The lists refresh when the tab becomes visible again (other writers — the
// desktop, the MCP sidecar — do not push notes). What the web cannot do
// (secret notes, reorder) is not shown. A note edits only once its full text
// has loaded.
import { computed, nextTick, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ListTodo, StickyNote } from 'lucide-vue-next'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import { provideListPane } from '@/composables/useListPane'
import { useConfirm } from '@/composables/useConfirm'
import { useToast } from '@/composables/useToast'
import { useSessionText } from '@/composables/useSessionText'
import {
  ITEM_NO_PROJECT,
  defaultItemListView,
  itemStatusCounts,
  matchesItemView,
  parseItemListDisplay,
  type ItemListView,
  type RadarById,
} from '@/lib/itemListView'
import { projectOptions as allProjectOptions, projectOptionsForIds } from '@/lib/projectOptions'
import { noteRow, todoRow, type ItemRow } from '@/components/items/itemRow'
import ItemSidebar from '@/components/items/ItemSidebar.vue'
import ItemHeader from '@/components/items/ItemHeader.vue'
import ItemBody from '@/components/items/ItemBody.vue'
import ItemCreatePaneView, { type ItemCreateInput } from '@/components/items/ItemCreatePaneView.vue'
import FocusAiPickProjectDialog from '@/components/focus/FocusAiPickProjectDialog.vue'
import { useQuickCapture } from '@/composables/useQuickCapture'
import { linkReference } from '@/lib/linkReference'
import { firstLine } from '@/lib/itemText'
import { formatDate, ymdToDate } from '@/lib/dateValue'
import { itemLinkTarget } from '@/lib/itemLinkTarget'
import { remoteLatenessById } from '@/lib/remoteTodoLateness'
import { createRetryMsgId } from '@/lib/remoteDesktop/retryMsgId'
import { usePlatform } from '@/lib/platform'
import { loadedNote, mapNote, mapNoteSummary, mapTodo, noteSave, todoSave } from '../sources/items'
import { hostHas } from '../../protocol'
import { useControllerSession } from '../../session'
import { useWebLinks } from '../useWebLinks'
import { itemCreateRequest, takeItemCreate } from '../itemCreate'
import { useWebFocusAi } from '../useWebFocusAi'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'

const props = defineProps<{
  kind: 'note' | 'todo'
  /** Open this item first (the surface's `id` param). */
  selectId: string | null
}>()
const emit = defineEmits<{
  /** The item picked in the list (for the surface params / URL). */
  select: [id: string]
  /** A relative link in the body: a file of the item's project. */
  'open-file': [projectId: string, path: string]
  /** 🚀 Start with AI made this session. */
  'open-session': [runId: string, projectId: string]
}>()

provideListPane(props.kind === 'note' ? 'notes' : 'todos', { autoHide: true })

const { t, locale } = useI18n()
const { toast } = useToast()
const { confirm } = useConfirm()
const { runLabel } = useSessionText()
const platform = usePlatform()
const session = useControllerSession()
const { dataStore, runStore } = session
const isNote = props.kind === 'note'
/** The Host takes a capture run on adds and project-scoped file reads. */
const itemsV2 = computed(() => hostHas(session.hostFeatures.value, 'items_v2'))

// ── Items ─────────────────────────────────────────────────────────────────────

const allRows = computed<ItemRow[]>(() =>
  isNote
    ? (dataStore.state.notes ?? []).map((n) => noteRow(mapNoteSummary(n)))
    : (dataStore.state.todos ?? []).map((x) => todoRow(mapTodo(x))),
)

const projectNames = computed<Record<string, string>>(() =>
  Object.fromEntries(runStore.state.projectList.map((p) => [p.id, p.name])),
)
const pickerOptions = computed(() => allProjectOptions(runStore.state.projectList))

// ── Todos: lateness ─────────────────────────────────────────────────────────

/** Ticks each minute, so a deadline passing turns its todo late. */
const now = ref(Date.now())
const nowTimer = setInterval(() => (now.value = Date.now()), 60_000)
const lateness = computed(() =>
  isNote || !dataStore.state.todos
    ? null
    : remoteLatenessById(dataStore.state.todos, now.value, dataStore.state.settings?.work_end),
)
const radar = computed<RadarById | null>(() => {
  const late = lateness.value
  if (!late) return null
  return Object.fromEntries(Object.entries(late).map(([id, item]) => [id, item.radar]))
})

// ── Sidebar state ─────────────────────────────────────────────────────────────

const search = ref('')
// The display part (sort, grouping, show done) is remembered per kind, as on
// the desktop; the filters are not.
const VIEW_KEY = `items.${props.kind}.view`
function loadDisplay() {
  try {
    return parseItemListDisplay(props.kind, JSON.parse(localStorage.getItem(VIEW_KEY) ?? 'null'))
  } catch {
    return parseItemListDisplay(props.kind, null)
  }
}
const listView = ref<ItemListView>({ ...defaultItemListView(props.kind), ...loadDisplay() })
watch(
  () => [listView.value.sort, listView.value.grouped, listView.value.showDone] as const,
  ([sort, grouped, showDone]) => {
    try {
      localStorage.setItem(VIEW_KEY, JSON.stringify({ sort, grouped, showDone }))
    } catch {
      /* storage unavailable */
    }
  },
)

const statusCounts = computed(() => itemStatusCounts(props.kind, allRows.value, listView.value, radar.value))
const emptyStore = computed(() => allRows.value.length === 0)
const errorLine = computed(() =>
  dataStore.state.error ?? (dataStore.state.failed.todos || dataStore.state.failed.notes ? t('controller.data.loadFailed') : null),
)

/** Projects of the filter menu: those with items, plus the one filtered on. */
const filterOptions = computed(() => {
  const ids = new Set<string>()
  for (const row of allRows.value) if (row.projectId) ids.add(row.projectId)
  if (listView.value.project && listView.value.project !== ITEM_NO_PROJECT) ids.add(listView.value.project)
  return projectOptionsForIds(ids, (id) => projectNames.value[id])
})

// Notes: the list only carries previews, so the Host searches the full bodies
// too (debounced); a row matches on its preview or as a Host hit.
let searchTimer: ReturnType<typeof setTimeout> | null = null
watch(search, (q) => {
  if (!isNote) return
  if (searchTimer) clearTimeout(searchTimer)
  searchTimer = setTimeout(() => dataStore.searchNotes(q), 250)
})
const bodyHits = computed(() => {
  const s = dataStore.state.noteSearch
  return isNote && s.ids && s.query === search.value.trim() ? new Set(s.ids) : null
})

const visibleRows = computed(() => {
  const q = search.value.trim().toLowerCase()
  const hits = bodyHits.value
  return allRows.value.filter(
    (row) =>
      matchesItemView(props.kind, row, listView.value, radar.value) &&
      (!q || row.hay.includes(q) || !!hits?.has(row.id)),
  )
})

// ── Selection ────────────────────────────────────────────────────────────────

const selectedId = ref<string | null>(null)

const listedTodo = computed(() => (isNote ? null : dataStore.state.todos?.find((x) => x.id === selectedId.value) ?? null))
const listedNote = computed(() => (isNote ? dataStore.state.notes?.find((x) => x.id === selectedId.value) ?? null : null))
const fullNote = computed(() => (isNote ? loadedNote(selectedId.value, dataStore.state.note) : null))

const displayItem = computed<Note | Todo | null>(() => {
  if (listedTodo.value) return mapTodo(listedTodo.value)
  if (fullNote.value) return mapNote({ ...fullNote.value, linked_run_count: listedNote.value?.linked_run_count })
  return listedNote.value ? mapNoteSummary(listedNote.value) : null
})

/** Editing (text, title, project) waits for a note's full text. */
const editable = computed(() => !isNote || !!fullNote.value)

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

/** Point the detail at `id` (null: nothing), with no unsaved-edit check. */
function show(id: string | null) {
  selectedId.value = id
  editing.value = false
  renaming.value = false
  if (!id) return
  if (isNote) dataStore.loadNote(id)
  emit('select', id)
}

async function select(id: string) {
  // Picking a row leaves the new-item form; its draft stays for next time.
  const leavingCreate = creating.value
  creating.value = false
  if (selectedId.value === id && !leavingCreate) return
  if (selectedId.value !== id && !(await confirmDiscard())) return
  if (selectedId.value !== id && !visibleRows.value.some((r) => r.id === id)) revealRow(id)
  show(id)
}

/** Make a row visible under the filters (an item opened from elsewhere). */
function revealRow(id: string) {
  const row = allRows.value.find((r) => r.id === id)
  if (!row) return
  search.value = ''
  if (!matchesItemView(props.kind, row, listView.value, radar.value)) {
    listView.value = { ...listView.value, status: '', project: '', showDone: listView.value.showDone || row.done }
  }
}

// The selected item vanished (deleted elsewhere, by the AI, or here). An
// unsaved draft is not dropped silently: it goes to the clipboard.
const selectedListed = computed(() => !!selectedId.value && allRows.value.some((r) => r.id === selectedId.value))
watch(selectedListed, (listed, before) => {
  if (listed || !before || !selectedId.value) return
  if (editing.value && bodyRef.value?.dirty) void rescueDraft(bodyRef.value.draftText())
  show(visibleRows.value[0]?.id ?? null)
})

async function rescueDraft(text: string) {
  try {
    await navigator.clipboard.writeText(text)
    toast.info(isNote ? t('item.deletedNoteDraftCopied') : t('item.deletedTodoDraftCopied'))
  } catch {
    toast.error(isNote ? t('item.deletedNoteDraftLost') : t('item.deletedTodoDraftLost'))
  }
}

// ── Edit ─────────────────────────────────────────────────────────────────────

function startEdit() {
  if (!displayItem.value || !editable.value) return
  renaming.value = false
  editing.value = true
}

// Esc / Cancel: a stray Esc must not silently drop a hand-written draft.
async function cancelEdit() {
  if (!(await confirmDiscard())) return
  editing.value = false
}

function startRename() {
  if (!editable.value) return
  if (isNote) renaming.value = true
  else startEdit()
}

const failed = () => dataStore.state.error ?? t('controller.data.errors.failed')

async function itemSaveFn(title: string, content: string): Promise<string | null> {
  if (fullNote.value) {
    return (await dataStore.saveNote(noteSave(fullNote.value, { title, content }))) ? null : failed()
  }
  if (listedTodo.value) {
    return (await dataStore.saveTodo(todoSave(listedTodo.value, { text: content }))) ? null : failed()
  }
  return failed()
}

async function commitRename(title: string) {
  renaming.value = false
  const base = fullNote.value
  if (!base || !title || title === base.title) return
  if (!(await dataStore.saveNote(noteSave(base, { title })))) toast.error(failed())
}

async function setProject(projectId: string | null) {
  if (fullNote.value) {
    if (!(await dataStore.saveNote(noteSave(fullNote.value, { projectId })))) toast.error(failed())
    return
  }
  if (!listedTodo.value) return
  const outcome = await dataStore.saveTodoAck(todoSave(listedTodo.value, { projectId }))
  // A todo a session / batch works on stays in its project (desktop "moveBusy").
  if (!outcome.ok) toast.error(outcome.code === 'run_active' ? t('item.moveBusy') : failed())
}

async function setDueDate(dueDate: string | null) {
  if (!listedTodo.value) return
  if (!(await dataStore.saveTodo(todoSave(listedTodo.value, { dueDate })))) toast.error(failed())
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

// ── Delete ───────────────────────────────────────────────────────────────────

async function remove() {
  const it = displayItem.value
  if (!it) return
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
  const done = isNote ? await dataStore.deleteNote(it.id) : await dataStore.deleteTodo(it.id)
  if (!done) {
    toast.error(failed())
    return
  }
  show(next)
}

/**
 * Delete a folder as the sidebar shows it: the items of the project (null =
 * "No project") that pass the current filters and search — hidden ones stay.
 */
async function removeGroup(projectId: string | null, label: string) {
  const ids = visibleRows.value.filter((r) => (r.projectId ?? null) === projectId).map((r) => r.id)
  if (!ids.length) return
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
    show(visibleRows.value.find((r) => !gone.has(r.id))?.id ?? null)
  }
  const deleted = await dataStore.deleteMany(props.kind, ids)
  if (deleted < ids.length) toast.error(t('item.deleteFolderFailed', { error: failed() }))
  else toast.success(t('item.folderDeleted', { n: ids.length }, ids.length))
}

// ── Linked sessions ─────────────────────────────────────────────────────────

const links = useWebLinks(props.kind)
const itemLinks = computed(() => links.linksOf(selectedId.value))
watch(
  () => [selectedId.value, links.enabled.value] as const,
  ([id]) => links.load(id),
  { immediate: true },
)

/** "New session from this note / todo": the item's reference in the composer. */
function newSession() {
  const it = displayItem.value
  if (!it) return
  const n = isNote ? (it as Note) : null
  const title = n ? n.title.trim() || firstLine(n.content) || t('item.untitled') : undefined
  void links.newSession(it.id, it.project_id, linkReference(props.kind, it.id, title), t('item.needProject'))
}

// ── 🚀 Start with AI ────────────────────────────────────────────────────────
// A session working on the todo (host feature `focus_ai`), then opened. A
// todo without a project asks for one first, as on the desktop
// (FocusAiPickProjectDialog): it is filed under the picked one, then started.

const ai = useWebFocusAi()
/** The todo waiting for a project before its session starts. */
const pickProjectFor = ref<string | null>(null)

async function startWithAi() {
  const it = listedTodo.value
  if (!it) return
  if (!it.project_id) {
    pickProjectFor.value = it.id
    return
  }
  await startIn(it.id, it.project_id)
}

async function startIn(todoId: string, projectId: string) {
  const runId = await ai.startWithAi(todoId, { onProjectRequired: () => (pickProjectFor.value = todoId) })
  if (runId) emit('open-session', runId, projectId)
}

/** The picker's answer: file the todo under `projectId`, then start. */
async function startInProject(projectId: string) {
  const todoId = pickProjectFor.value
  pickProjectFor.value = null
  const base = todoId ? dataStore.state.todos?.find((x) => x.id === todoId) : null
  if (!todoId || !base) return
  const outcome = await dataStore.saveTodoAck(todoSave(base, { projectId }))
  if (!outcome.ok) {
    toast.error(outcome.code === 'run_active' ? t('item.moveBusy') : failed())
    return
  }
  await startIn(todoId, projectId)
}

// ── Body links ──────────────────────────────────────────────────────────────

/** A URL opens in a new tab; a relative path opens the file viewer on the item's project. */
function onBodyLinkClick(e: MouseEvent) {
  const anchor = (e.target as HTMLElement).closest('a') as HTMLAnchorElement | null
  if (!anchor) return
  e.preventDefault()
  const target = itemLinkTarget(anchor.getAttribute('href'))
  if (!target) return
  if (target.kind === 'external') {
    platform.openExternal(target.url)
    return
  }
  const projectId = displayItem.value?.project_id
  if (!projectId || !itemsV2.value) {
    toast.error(t('item.noProjectPath'))
    return
  }
  emit('open-file', projectId, target.path)
}

// ── New item ────────────────────────────────────────────────────────────────
// "+ New" shows the capture form in the detail pane (the desktop's create
// pane, with a draft row on top of the list); once saved, the new item opens.

const capture = useQuickCapture()
const creating = ref(false)
const createFormRef = ref<InstanceType<typeof ItemCreatePaneView> | null>(null)

function newMsgId(): string {
  return typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function'
    ? crypto.randomUUID()
    : `${Date.now()}-${Math.random().toString(36).slice(2)}`
}
/** One id per item being written: a retry of the same content after a lost
 * ack adds it once, an edited draft gets a new id (an older Host, without
 * `linked_sessions`, ignores it). */
const createMsgId = createRetryMsgId(newMsgId)

async function startCreate(context: { projectId: string | null; runId: string | null }) {
  if (editing.value && !(await confirmDiscard())) return
  editing.value = false
  renaming.value = false
  // The capture draft is shared by the Todos and Notes panes: point it at this
  // kind. Only a Host that links it is given the session it came from.
  capture.openCapture({ tab: props.kind, context: { ...context, runId: itemsV2.value ? context.runId : null } })
  capture.tab.value = props.kind
  creating.value = true
  await nextTick()
  createFormRef.value?.focus()
}

function openCreate() {
  const scoped = listView.value.project && listView.value.project !== ITEM_NO_PROJECT ? listView.value.project : null
  void startCreate({ projectId: scoped, runId: null })
}

// ⌥⌘N / the palette's "New todo / note" (../itemCreate): answered once mounted.
watch(
  () => itemCreateRequest.value?.id,
  () => {
    const req = takeItemCreate(props.kind)
    if (req) void startCreate({ projectId: req.projectId, runId: req.runId })
  },
  { immediate: true },
)

/** The name of the session the capture came from (the "From session" chip). */
const runName = computed(() => {
  const id = capture.runId.value
  const run = id ? runStore.state.runList.find((r) => r.id === id) : null
  return run ? runLabel({ title: run.title ?? null, runType: run.type, refNumber: run.ref_number ?? null }) : null
})

async function createItem(input: ItemCreateInput): Promise<string | null> {
  const clientMsgId = createMsgId.idFor(input)
  const runId = itemsV2.value ? input.runId : null
  const outcome =
    input.kind === 'todo'
      ? await dataStore.addTodo({
          text: input.text,
          projectId: input.projectId,
          dueDate: input.dueDate,
          dueTime: input.dueTime,
          priority: input.priority,
          estimateMin: input.estimateMin,
          sourceUrl: input.sourceUrl,
          clientMsgId,
          runId,
        })
      : await dataStore.addNote({ title: input.title, content: input.content, projectId: input.projectId, clientMsgId, runId })
  if (!outcome.ok) throw new Error(failed())
  createMsgId.done()
  return outcome.itemId
}

/** Saved: the new item opens — or, with "Keep adding" on, the form stays for the next one. */
function onCreated(id: string | null, keepGoing: boolean) {
  if (keepGoing) return
  creating.value = false
  if (id) void select(id)
}

/** The draft's row on top of the list: what is typed, its project and deadline. */
const draftRow = computed(() => {
  if (!creating.value) return null
  const title = isNote
    ? capture.noteTitle.value.trim() || firstLine(capture.noteContent.value)
    : firstLine(capture.todoText.value)
  const pid = capture.projectId.value
  const parts = [pid ? projectNames.value[pid] ?? pid : t('item.noProject')]
  const due = isNote ? null : ymdToDate(capture.todoMeta.value.dueDate)
  if (due) parts.push(formatDate(due, locale.value, { day: 'numeric', month: 'short' }))
  return { title, sub: parts.join(' · ') }
})

// ── Load / reload ───────────────────────────────────────────────────────────

function reload() {
  if (isNote) dataStore.loadNotes()
  else dataStore.loadTodos()
}

/** ⋯ → Reload: spins until the list (re)arrives or the read fails. */
const reloading = ref(false)
let reloadTimer: ReturnType<typeof setTimeout> | null = null
function stopReloading() {
  reloading.value = false
  if (reloadTimer) clearTimeout(reloadTimer)
  reloadTimer = null
}
watch(
  () => [isNote ? dataStore.state.notes : dataStore.state.todos, dataStore.state.failed.notes, dataStore.state.failed.todos],
  stopReloading,
)
function reloadAll() {
  reloading.value = true
  if (reloadTimer) clearTimeout(reloadTimer)
  reloadTimer = setTimeout(stopReloading, 15_000)
  refresh()
}

/** Fetch the list, the open note and its links again (not while editing). */
function refresh() {
  reload()
  const id = selectedId.value
  if (id && isNote && !editing.value) dataStore.loadNote(id)
  links.load(id)
}

// Back on the tab: other writers (the desktop, the AI through MCP) push no notes.
function onVisible() {
  if (document.visibilityState === 'visible' && !editing.value && !creating.value) refresh()
}

onMounted(() => {
  document.addEventListener('visibilitychange', onVisible)
  const failedLoad = isNote ? dataStore.state.failed.notes : dataStore.state.failed.todos
  const list = isNote ? dataStore.state.notes : dataStore.state.todos
  if (list === null && !failedLoad) reload()
})
onBeforeUnmount(() => {
  document.removeEventListener('visibilitychange', onVisible)
  clearInterval(nowTimer)
  if (searchTimer) clearTimeout(searchTimer)
  if (reloadTimer) clearTimeout(reloadTimer)
})

// The surface's `id`: on open, and when the open tab is re-pointed (a session's
// linked todo, Back / Forward).
watch(
  () => props.selectId,
  (id) => {
    if (id) void select(id)
  },
  { immediate: true },
)
</script>

<template>
  <div class="flex h-full min-h-0 w-full overflow-hidden" :data-pane-key="isNote ? 'notes' : 'todos'">
    <ItemSidebar
      v-model:search="search"
      v-model:view="listView"
      :kind="kind"
      :rows="visibleRows"
      :empty-store="emptyStore"
      :selected-id="creating ? null : selectedId"
      :project-options="filterOptions"
      :project-names="projectNames"
      :error="errorLine"
      :pinned="false"
      :reloading="reloading"
      :embedded="true"
      :lateness="lateness"
      :counts="statusCounts"
      :can-add="true"
      :draft="draftRow"
      @select="select"
      @add="openCreate"
      @open-draft="createFormRef?.focus()"
      @toggle-done="(id) => dataStore.toggleTodo(id)"
      @delete-group="removeGroup"
      @reload="reloadAll"
      @retry="reloadAll"
    />

    <!-- New item: laid out like an item's detail; saved, the item opens here. -->
    <ItemCreatePaneView
      v-if="creating"
      ref="createFormRef"
      :kind="kind"
      :project-options="pickerOptions"
      :run-name="runName"
      :save="createItem"
      @saved="onCreated"
      @dismiss="creating = false"
    />

    <section v-else-if="displayItem" class="flex min-w-0 flex-1 flex-col">
      <ItemHeader
        :kind="kind"
        :item="displayItem"
        :links="itemLinks"
        :renaming="renaming"
        :editing="editing"
        :can-save="!!bodyRef?.canSave"
        :saving="!!bodyRef?.saving"
        :copied-id="copiedId"
        :project-options="editable ? pickerOptions : undefined"
        :can-rename="editable"
        :can-start-with-ai="!isNote && ai.enabled.value"
        :show-sessions="links.enabled.value"
        @start-rename="startRename"
        @commit-rename="commitRename"
        @cancel-rename="renaming = false"
        @edit="startEdit"
        @cancel-edit="cancelEdit"
        @save="bodyRef?.save()"
        @toggle-done="() => selectedId && dataStore.toggleTodo(selectedId)"
        @copy-id="copyId"
        @delete="remove"
        @set-project="setProject"
        @set-due-date="setDueDate"
        @open-run="links.open"
        @unlink-run="(link) => links.unlink(selectedId, link)"
        @new-session="newSession"
        @start-with-ai="startWithAi"
      />
      <ItemBody
        ref="bodyRef"
        :kind="kind"
        :item="displayItem"
        :editing="editing && editable"
        :save-fn="itemSaveFn"
        :on-body-link-click="onBodyLinkClick"
        @saved="editing = false"
        @cancel="cancelEdit"
      />
    </section>

    <DetailEmpty
      v-else
      :icon="isNote ? StickyNote : ListTodo"
      :text="isNote ? t('item.noSelectionNote') : t('item.noSelectionTodo')"
    />

    <FocusAiPickProjectDialog
      v-if="!isNote"
      :open="!!pickProjectFor"
      :options="pickerOptions"
      @close="pickProjectFor = null"
      @confirm="startInProject"
    />
  </div>
</template>
