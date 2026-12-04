<script setup lang="ts">
// Body of the web Todos / Notes pane: the shared ItemSidebar / ItemHeader /
// ItemBody over the controller's dataStore. Project, due date, note title and
// text save through saveTodo / saveNote; what the web cannot do (new items,
// delete, linked sessions, start with AI, secret notes, reorder) is not shown.
// A note edits only once its full text has loaded — the list carries previews.
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ListTodo, StickyNote } from 'lucide-vue-next'
import DetailEmpty from '@/components/listDetail/DetailEmpty.vue'
import { provideListPane } from '@/composables/useListPane'
import { useToast } from '@/composables/useToast'
import {
  ITEM_NO_PROJECT,
  defaultItemListView,
  itemStatusCounts,
  matchesItemView,
  type ItemListView,
} from '@/lib/itemListView'
import { projectOptions as allProjectOptions, projectOptionsForIds } from '@/lib/projectOptions'
import { noteRow, todoRow, type ItemRow } from '@/components/items/itemRow'
import ItemSidebar from '@/components/items/ItemSidebar.vue'
import ItemHeader from '@/components/items/ItemHeader.vue'
import ItemBody from '@/components/items/ItemBody.vue'
import { loadedNote, mapNote, mapNoteSummary, mapTodo, noteSave, todoSave } from '../sources/items'
import { useControllerSession } from '../../session'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'

const props = defineProps<{
  kind: 'note' | 'todo'
  /** Open this item first (the surface's `id` param). */
  selectId: string | null
}>()
/** The item picked in the list (for the surface params / URL). */
const emit = defineEmits<{ select: [id: string] }>()

provideListPane(props.kind === 'note' ? 'notes' : 'todos', { autoHide: true })

const { t } = useI18n()
const { toast } = useToast()
const session = useControllerSession()
const { dataStore, runStore } = session
const isNote = props.kind === 'note'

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

// ── Sidebar state ─────────────────────────────────────────────────────────────

const search = ref('')
const listView = ref<ItemListView>(defaultItemListView(props.kind))
const statusCounts = computed(() => itemStatusCounts(props.kind, allRows.value, listView.value, null))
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

const visibleRows = computed(() => {
  const q = search.value.trim().toLowerCase()
  return allRows.value.filter(
    (row) => matchesItemView(props.kind, row, listView.value, null) && (!q || row.hay.includes(q)),
  )
})

// ── Selection ────────────────────────────────────────────────────────────────

const selectedId = ref<string | null>(null)

const listedTodo = computed(() => (isNote ? null : dataStore.state.todos?.find((x) => x.id === selectedId.value) ?? null))
const listedNote = computed(() => (isNote ? dataStore.state.notes?.find((x) => x.id === selectedId.value) ?? null : null))
const fullNote = computed(() => (isNote ? loadedNote(selectedId.value, dataStore.state.note) : null))

const displayItem = computed<Note | Todo | null>(() => {
  if (listedTodo.value) return mapTodo(listedTodo.value)
  if (fullNote.value) return mapNote(fullNote.value)
  return listedNote.value ? mapNoteSummary(listedNote.value) : null
})

/** Editing (text, title, project) waits for a note's full text. */
const editable = computed(() => !isNote || !!fullNote.value)

function select(id: string) {
  if (selectedId.value === id) return
  selectedId.value = id
  editing.value = false
  renaming.value = false
  if (isNote) dataStore.loadNote(id)
  emit('select', id)
}

// ── Edit ─────────────────────────────────────────────────────────────────────

const editing = ref(false)
const renaming = ref(false)
const bodyRef = ref<InstanceType<typeof ItemBody> | null>(null)

function startEdit() {
  if (!displayItem.value || !editable.value) return
  renaming.value = false
  editing.value = true
}

function startRename() {
  if (editable.value) renaming.value = true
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
  const ok = fullNote.value
    ? await dataStore.saveNote(noteSave(fullNote.value, { projectId }))
    : listedTodo.value
      ? await dataStore.saveTodo(todoSave(listedTodo.value, { projectId }))
      : true
  if (!ok) toast.error(failed())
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

function reload() {
  if (isNote) dataStore.loadNotes()
  else dataStore.loadTodos()
}

// ── Load ─────────────────────────────────────────────────────────────────────

onMounted(() => {
  const failedLoad = isNote ? dataStore.state.failed.notes : dataStore.state.failed.todos
  const list = isNote ? dataStore.state.notes : dataStore.state.todos
  if (list === null && !failedLoad) reload()
})
// The surface's `id`: on open, and when the open tab is re-pointed (a session's
// linked todo, Back / Forward).
watch(
  () => props.selectId,
  (id) => {
    if (id) select(id)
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
      :selected-id="selectedId"
      :project-options="filterOptions"
      :project-names="projectNames"
      :error="errorLine"
      :pinned="false"
      :reloading="false"
      :embedded="true"
      :counts="statusCounts"
      :can-add="false"
      @select="select"
      @toggle-done="(id) => dataStore.toggleTodo(id)"
      @reload="reload"
      @retry="reload"
    />

    <section v-if="displayItem" class="flex min-w-0 flex-1 flex-col">
      <ItemHeader
        :kind="kind"
        :item="displayItem"
        :links="[]"
        :renaming="renaming"
        :editing="editing"
        :can-save="!!bodyRef?.canSave"
        :saving="!!bodyRef?.saving"
        :copied-id="copiedId"
        :project-options="editable ? pickerOptions : undefined"
        :can-rename="editable"
        :can-delete="false"
        :show-sessions="false"
        @start-rename="startRename"
        @commit-rename="commitRename"
        @cancel-rename="renaming = false"
        @edit="startEdit"
        @cancel-edit="editing = false"
        @save="bodyRef?.save()"
        @toggle-done="() => selectedId && dataStore.toggleTodo(selectedId)"
        @copy-id="copyId"
        @set-project="setProject"
        @set-due-date="setDueDate"
      />
      <ItemBody
        ref="bodyRef"
        :kind="kind"
        :item="displayItem"
        :editing="editing && editable"
        :save-fn="itemSaveFn"
        @saved="editing = false"
        @cancel="editing = false"
      />
    </section>

    <DetailEmpty
      v-else
      :icon="isNote ? StickyNote : ListTodo"
      :text="isNote ? t('item.noSelectionNote') : t('item.noSelectionTodo')"
    />
  </div>
</template>
