<script setup lang="ts">
/**
 * Notes / Todos pane for the Remote Control desktop layout. Handles both kinds
 * via `props.surface.surface` ('todos' | 'notes'). Uses the same shared
 * ItemSidebar / ItemHeader / ItemBody components as the desktop ItemListWindow.
 *
 * Unsupported desktop actions (delete, new session, start-with-AI, make-secret,
 * drag-reorder) are hidden via `can-*` props or not wired up.
 */
import { computed, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { provideListPane } from '@/composables/useListPane'
import { defaultItemListView, itemStatusCounts, matchesItemView, type ItemListView } from '@/lib/itemListView'
import { noteRow, todoRow, type ItemRow } from '@/components/items/itemRow'
import ItemSidebar from '@/components/items/ItemSidebar.vue'
import ItemHeader from '@/components/items/ItemHeader.vue'
import ItemBody from '@/components/items/ItemBody.vue'
import { mapNote, mapNoteSummary, mapTodo } from '../sources/items'
import { useControllerSession } from '../../session'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'
import type { PaneProps, PaneEmits } from '../panes'

const props = defineProps<PaneProps>()
defineEmits<PaneEmits>()

const kind = computed<'note' | 'todo'>(() => {
  if (props.surface.kind === 'surface' && props.surface.surface === 'notes') return 'note'
  return 'todo'
})

provideListPane(computed(() => (kind.value === 'note' ? 'notes' : 'todos')).value, { autoHide: true })

const { t } = useI18n()
const session = useControllerSession()
const dataStore = session.dataStore

// ── Items ─────────────────────────────────────────────────────────────────────

const allNotes = computed(() => (dataStore.state.notes ?? []).map(mapNoteSummary))
const allTodos = computed(() => (dataStore.state.todos ?? []).map(mapTodo))

const allItems = computed<Note[] | Todo[]>(() => (kind.value === 'note' ? allNotes.value : allTodos.value) as Note[] | Todo[])

const allRows = computed<ItemRow[]>(() =>
  kind.value === 'note'
    ? allNotes.value.map(noteRow)
    : allTodos.value.map(todoRow),
)

// ── Sidebar state ─────────────────────────────────────────────────────────────

const search = ref('')
const listView = ref<ItemListView>(defaultItemListView(kind.value))
const statusCounts = computed(() => itemStatusCounts(kind.value, allRows.value, listView.value, null))
const emptyStore = computed(() => allRows.value.length === 0)
const errorLine = computed(() =>
  dataStore.state.error ?? (dataStore.state.failed.todos || dataStore.state.failed.notes ? t('common.loadFailed') : null),
)

const visibleRows = computed(() => {
  const q = search.value.trim().toLowerCase()
  return allRows.value.filter(
    (row) => matchesItemView(kind.value, row, listView.value, null) && (!q || row.hay.includes(q)),
  )
})

// ── Selection ────────────────────────────────────────────────────────────────

const selectedId = ref<string | null>(null)

const item = computed<Note | Todo | null>(() => {
  const id = selectedId.value
  if (!id) return null
  return (allItems.value as Array<Note | Todo>).find((x) => x.id === id) ?? null
})

function select(id: string) {
  selectedId.value = id
  if (kind.value === 'note') dataStore.loadNote(id)
}

// When the note detail is loaded, switch the item to the full content
const noteDetail = computed<Note | null>(() => {
  const n = dataStore.state.note
  if (!n || kind.value !== 'note') return null
  return mapNote(n)
})

const displayItem = computed<Note | Todo | null>(() => {
  if (kind.value === 'note' && noteDetail.value?.id === selectedId.value) {
    return noteDetail.value
  }
  return item.value
})

// ── Edit ─────────────────────────────────────────────────────────────────────

const editing = ref(false)
const renaming = ref(false)
const bodyRef = ref<InstanceType<typeof ItemBody> | null>(null)

function startEdit() {
  if (!displayItem.value) return
  renaming.value = false
  editing.value = true
}

function cancelEdit() {
  editing.value = false
}

function onSaved() {
  editing.value = false
}

async function itemSaveFn(title: string, content: string): Promise<string | null> {
  const it = displayItem.value
  if (!it) return 'no item'
  if (kind.value === 'note') {
    const saved = await dataStore.saveNote({
      id: it.id,
      title,
      content,
      projectId: it.project_id ?? '',
      base: dataStore.state.note ?? undefined,
    })
    return saved ? null : (dataStore.state.error ?? 'save failed')
  } else {
    const ok = await dataStore.saveTodo({
      id: it.id,
      text: content,
      dueDate: (it as Todo).due_date ?? '',
      projectId: it.project_id ?? '',
      base: dataStore.state.todos?.find((x) => x.id === it.id),
    })
    return ok ? null : (dataStore.state.error ?? 'save failed')
  }
}

// ── Load ─────────────────────────────────────────────────────────────────────

onMounted(() => {
  if (kind.value === 'todo' && dataStore.state.todos === null && !dataStore.state.failed.todos) {
    dataStore.loadTodos()
  } else if (kind.value === 'note' && dataStore.state.notes === null && !dataStore.state.failed.notes) {
    dataStore.loadNotes()
  }
})

watch(kind, (k) => {
  selectedId.value = null
  editing.value = false
  renaming.value = false
  if (k === 'todo' && dataStore.state.todos === null) dataStore.loadTodos()
  else if (k === 'note' && dataStore.state.notes === null) dataStore.loadNotes()
})

// Pre-select from surface params
onMounted(() => {
  if (props.surface.kind === 'surface' && props.surface.params?.id) {
    selectedId.value = props.surface.params.id as string
    if (kind.value === 'note') dataStore.loadNote(props.surface.params.id as string)
  }
})
</script>

<template>
  <div class="flex h-full min-h-0 w-full overflow-hidden" :data-pane-key="kind === 'note' ? 'notes' : 'todos'">
    <ItemSidebar
      v-model:search="search"
      v-model:view="listView"
      :kind="kind"
      :rows="visibleRows"
      :empty-store="emptyStore"
      :selected-id="selectedId"
      :project-options="[]"
      :project-names="{}"
      :error="errorLine"
      :pinned="false"
      :reloading="false"
      :embedded="true"
      :counts="statusCounts"
      @select="select"
      @add="() => {}"
      @open-draft="() => {}"
      @toggle-done="(id) => dataStore.toggleTodo(id)"
      @delete-group="() => {}"
      @toggle-pin="() => {}"
      @dock="() => {}"
      @reload="kind === 'todo' ? dataStore.loadTodos() : dataStore.loadNotes()"
      @retry="kind === 'todo' ? dataStore.loadTodos() : dataStore.loadNotes()"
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
        :copied-id="false"
        :can-make-secret="false"
        :can-start-with-ai="false"
        :project-options="[]"
        @start-rename="() => {}"
        @commit-rename="() => {}"
        @cancel-rename="renaming = false"
        @edit="startEdit"
        @cancel-edit="cancelEdit"
        @save="bodyRef?.save()"
        @toggle-done="() => selectedId && dataStore.toggleTodo(selectedId)"
        @open-run="() => {}"
        @unlink-run="() => {}"
        @new-session="() => {}"
        @start-with-ai="() => {}"
        @copy-id="() => {}"
        @make-secret="() => {}"
        @delete="() => {}"
        @set-project="() => {}"
        @set-due-date="() => {}"
      />
      <ItemBody
        ref="bodyRef"
        :kind="kind"
        :item="displayItem"
        :editing="editing"
        :save-fn="itemSaveFn"
        @saved="onSaved"
        @cancel="cancelEdit"
      />
    </section>

    <div v-else class="flex flex-1 items-center justify-center">
      <p class="text-sm text-muted-foreground">
        {{ kind === 'note' ? t('item.noSelectionNote') : t('item.noSelectionTodo') }}
      </p>
    </div>
  </div>
</template>
