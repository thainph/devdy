<script setup lang="ts">
/**
 * Create or edit one todo on the phone Controller — a full-height screen laid
 * out like the note editor: title, project, due date (with Today / Tomorrow /
 * Next week / No date chips) and a note.
 *
 * Writes go through the `save` / `remove` props; the screen only goes back once
 * the Host accepted them, and stays (busy) meanwhile.
 *
 * Save and the "⋯" menu (Delete) sit in the header, and the screen follows the
 * visual viewport, so neither is ever under the soft keyboard (P8). Delete and
 * leaving with unsaved edits are confirmed in a bottom sheet.
 */
import { computed, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronLeft, X } from 'lucide-vue-next'
import { AppSelect, Banner, Input, Textarea } from '@/components/ui'
import {
  activeDueChip,
  DUE_CHIPS,
  dueFromChip,
  joinTodoText,
  splitTodoText,
  type DueChip,
} from '@/lib/remoteTodos'
import { useViewportShellStyle } from '../composables/useViewport'
import ControllerHeader from './ControllerHeader.vue'
import EditorConfirmSheet from './EditorConfirmSheet.vue'
import EditorHeaderActions from './EditorHeaderActions.vue'
import HeaderButton from './HeaderButton.vue'
import type { ProjectInfo, TodoInfo } from '../protocol'
import type { TodoSave } from '../dataStore'

// ── draft persistence ────────────────────────────────────────────────────────
const DRAFT_PREFIX = 'devdy.controller.todo-draft:'

interface TodoDraft { title: string; note: string; dueDate: string; projectId: string }

function draftKey(todoId: string | null): string {
  return DRAFT_PREFIX + (todoId ?? 'new')
}

function readTodoDraft(todoId: string | null): TodoDraft | null {
  try {
    const raw = localStorage.getItem(draftKey(todoId))
    if (!raw) return null
    const v = JSON.parse(raw)
    if (v && typeof v === 'object') return v as TodoDraft
  } catch { /* storage unavailable */ }
  return null
}

function writeTodoDraft(todoId: string | null, draft: TodoDraft): void {
  try {
    if (draft.title || draft.note) localStorage.setItem(draftKey(todoId), JSON.stringify(draft))
    else localStorage.removeItem(draftKey(todoId))
  } catch { /* storage unavailable */ }
}

function clearTodoDraft(todoId: string | null): void {
  try { localStorage.removeItem(draftKey(todoId)) } catch { /* ignore */ }
}

const props = defineProps<{
  /** The todo being edited; null for a new one. */
  todo: TodoInfo | null
  projects: ProjectInfo[]
  /** Project a new todo starts in ('' = none). */
  defaultProjectId: string
  /** Today as local `YYYY-MM-DD`. */
  today: string
  busy: boolean
  error: string | null
  save: (input: TodoSave) => Promise<boolean>
  remove: (id: string) => Promise<boolean>
}>()

const emit = defineEmits<{
  back: []
  'clear-error': []
}>()

const { t } = useI18n()
const shellStyle = useViewportShellStyle()

const title = ref('')
const note = ref('')
const dueDate = ref('')
const projectId = ref('')
const confirmingDelete = ref(false)
const localError = ref<string | null>(null)
const confirmingLeave = ref(false)

watch(
  () => props.todo,
  (todo) => {
    const todoId = todo?.id ?? null
    const parts = splitTodoText(todo?.text ?? '')
    // Restore draft for new todos on first mount.
    if (!todo) {
      const draft = readTodoDraft(null)
      if (draft) {
        title.value = draft.title
        note.value = draft.note
        dueDate.value = draft.dueDate
        projectId.value = draft.projectId || props.defaultProjectId
        confirmingDelete.value = false
        localError.value = null
        return
      }
    }
    title.value = parts.title
    note.value = parts.note
    dueDate.value = todo?.due_date ?? ''
    projectId.value = todo ? (todo.project_id ?? '') : props.defaultProjectId
    confirmingDelete.value = false
    localError.value = null
    void todoId
  },
  { immediate: true },
)

// Persist edits as a draft.
watch([title, note, dueDate, projectId], ([t0, n, d, p]) => {
  writeTodoDraft(props.todo?.id ?? null, { title: t0, note: n, dueDate: d, projectId: p })
})

/** True when the user has edits that differ from the last saved state. */
const hasUnsavedEdits = computed(() => {
  const parts = splitTodoText(props.todo?.text ?? '')
  return (
    title.value !== parts.title ||
    note.value !== parts.note ||
    dueDate.value !== (props.todo?.due_date ?? '') ||
    projectId.value !== (props.todo ? (props.todo.project_id ?? '') : props.defaultProjectId)
  )
})

function requestBack(): void {
  if (hasUnsavedEdits.value) {
    confirmingLeave.value = true
  } else {
    doBack()
  }
}

function doBack(): void {
  clearTodoDraft(props.todo?.id ?? null)
  confirmingLeave.value = false
  emit('back')
}

// Browser / swipe Back goes through the same unsaved-changes check.
defineExpose({ requestBack })

const projectOptions = computed(() => [
  { value: '', label: t('controller.data.noProject') },
  ...props.projects.map((p) => ({ value: p.id, label: p.name })),
])

const activeChip = computed(() => activeDueChip(dueDate.value, props.today))

function pickChip(chip: DueChip): void {
  dueDate.value = dueFromChip(chip, props.today)
}

async function submit(): Promise<void> {
  if (props.busy) return
  if (!title.value.trim()) {
    localError.value = t('controller.todo.sheet.needsTitle')
    return
  }
  localError.value = null
  const ok = await props.save({
    id: props.todo?.id ?? null,
    text: joinTodoText(title.value, note.value),
    dueDate: dueDate.value,
    projectId: projectId.value,
    base: props.todo,
  })
  if (ok) {
    clearTodoDraft(props.todo?.id ?? null)
    emit('back')
  }
}

/** Confirmed in the sheet; the sheet stays (busy) until the Host answers. */
async function onDelete(): Promise<void> {
  if (!props.todo || props.busy) return
  const ok = await props.remove(props.todo.id)
  confirmingDelete.value = false
  if (ok) {
    clearTodoDraft(props.todo.id)
    emit('back')
  }
}

const banner = computed(() => localError.value ?? props.error)
function clearBanner(): void {
  localError.value = null
  emit('clear-error')
}
</script>

<template>
  <div class="app-shell relative flex min-h-0 flex-col bg-background text-foreground" :style="shellStyle">
    <ControllerHeader :title="todo ? t('controller.todo.sheet.editTitle') : t('controller.todo.sheet.newTitle')">
      <template #leading>
        <HeaderButton class="-ml-1.5" :label="t('controller.data.back')" @click="requestBack">
          <ChevronLeft class="h-5 w-5" :stroke-width="2" />
        </HeaderButton>
      </template>
      <EditorHeaderActions
        :saving="busy"
        :delete-label="todo ? t('controller.todo.sheet.delete') : undefined"
        @save="submit"
        @delete="confirmingDelete = true"
      />
    </ControllerHeader>

    <Banner
      v-if="banner"
      tone="destructive"
      class="shrink-0 gap-2 rounded-none border-x-0 border-t-0 px-3 py-2 text-xs"
    >
      {{ banner }}
      <template #actions>
        <button
          class="shrink-0 cursor-pointer text-destructive"
          :title="t('controller.data.dismiss')"
          :aria-label="t('controller.data.dismiss')"
          @click="clearBanner"
        >
          <X class="h-3.5 w-3.5" :stroke-width="2" />
        </button>
      </template>
    </Banner>

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))]">
      <form class="flex min-h-full flex-col" @submit.prevent="submit">
        <label class="mb-3 block">
          <span class="mb-1 block text-meta text-muted-foreground">{{ t('controller.todo.sheet.title') }}</span>
          <Input
            v-model="title"
            size="md"
            class="w-full"
            autocomplete="off"
            enterkeyhint="done"
            :placeholder="t('controller.todo.sheet.titlePlaceholder')"
          />
        </label>

        <div class="mb-3">
          <span class="mb-1 block text-meta text-muted-foreground">{{ t('controller.data.project') }}</span>
          <AppSelect v-model="projectId" size="md" class="w-full" :options="projectOptions" />
        </div>

        <label class="mb-2 block">
          <span class="mb-1 block text-meta text-muted-foreground">{{ t('controller.todo.sheet.due') }}</span>
          <Input v-model="dueDate" type="date" size="md" class="w-full" />
        </label>
        <div class="mb-3 flex flex-wrap gap-1.5">
          <button
            v-for="chip in DUE_CHIPS"
            :key="chip"
            type="button"
            class="rounded-full border px-2.5 py-1 text-xs transition-colors cursor-pointer"
            :class="
              activeChip === chip
                ? 'border-primary bg-primary/15 text-foreground'
                : 'border-border bg-secondary text-muted-foreground hover:text-foreground'
            "
            @click="pickChip(chip)"
          >
            {{ t(`controller.todo.chips.${chip}`) }}
          </button>
        </div>

        <label class="mb-3 flex flex-1 flex-col">
          <span class="mb-1 block text-meta text-muted-foreground">{{ t('controller.todo.sheet.note') }}</span>
          <Textarea
            v-model="note"
            size="md"
            class="min-h-[10rem] w-full flex-1 resize-none"
            :placeholder="t('controller.todo.sheet.notePlaceholder')"
          />
        </label>
      </form>
    </main>

    <EditorConfirmSheet
      :open="confirmingDelete"
      :title="t('controller.todo.sheet.deleteTitle')"
      :body="t('controller.todo.sheet.deleteBody', { title: splitTodoText(todo?.text ?? '').title })"
      :confirm-label="t('controller.todo.sheet.deleteConfirm')"
      :cancel-label="t('controller.data.cancel')"
      :busy="busy"
      trash
      @confirm="onDelete"
      @cancel="confirmingDelete = false"
    />
    <EditorConfirmSheet
      :open="confirmingLeave"
      :title="t('controller.confirm.unsavedChanges')"
      :body="t('controller.confirm.unsavedBody')"
      :confirm-label="t('controller.confirm.discard')"
      :cancel-label="t('controller.confirm.keep')"
      @confirm="doBack"
      @cancel="confirmingLeave = false"
    />
  </div>
</template>
