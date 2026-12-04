<script setup lang="ts">
// Header of the Notes / Todos window's detail pane — the sibling of
// SlackThreadHeader, same layout and controls:
//
//   row 1  note: title (click → inline rename) · todo: text's first line
//          (click → edit) — wraps up to 3 lines
//   row 2  note: updated · N characters / todo: created · from <session> · due,
//          then [Sessions (n) ▾ — linked sessions · New session from this …]
//          | (todo) ✓ Done · ✎ Edit · (note) ⧉ Copy ID (not in ⋯) · ⋯ (Copy ID ·
//          Delete)
//
// The project (and a todo's deadline) are picked in the header's action row,
// like a Slack thread's project.
//
// While editing, the actions give way to Cancel · Save (⌘/Ctrl+Enter / Esc do
// the same inside the fields). Narrow pane: the meta line truncates, then the
// actions wrap under it.
import { computed } from 'vue'
import ListPaneButtons from '@/components/listDetail/ListPaneButtons.vue'
import { useI18n } from 'vue-i18n'
import { Check, Copy, LockKeyhole, Pencil, Rocket, X } from 'lucide-vue-next'
import { Button, DatePicker, DropdownItem } from '@/components/ui'
import InlineRenameInput from '@/components/InlineRenameInput.vue'
import LinkedSessionsMenu from '@/components/sessions/LinkedSessionsMenu.vue'
import ProjectSelectPure from '@/components/ProjectSelectPure.vue'
import DetailActionsMenu from '@/components/sessions/DetailActionsMenu.vue'
import { useSessionText } from '@/composables/useSessionText'
import { firstLine, relativeAge } from '@/lib/itemText'
import { formatFullDate } from '@/lib/slackThreadUtils'
import { daysUntil, dueStatus, localYmd } from '@/lib/todoDue'
import type { SessionLink } from '@/lib/sessionLinks'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'
import type { ProjectOption } from '@/lib/projectOptions'

const props = withDefaults(defineProps<{
  kind: 'note' | 'todo'
  item: Note | Todo
  /** Sessions linked to the item. */
  links: SessionLink[]
  renaming: boolean
  editing: boolean
  canSave: boolean
  saving: boolean
  /** Copy ID just fired: its icon becomes a tick. */
  copiedId: boolean
  /** A note can move into the secret notes vault (local windows only). */
  canMakeSecret?: boolean
  /** An open todo can start an AI session working on it ("Start with AI"). */
  canStartWithAi?: boolean
  /** Pre-computed project options for the header picker; absent = no picker. */
  projectOptions?: ProjectOption[]
  /** A note's title renames inline on click. */
  canRename?: boolean
  /** ⋯ offers Delete. */
  canDelete?: boolean
  /** The Sessions menu (linked sessions, New session) is shown. */
  showSessions?: boolean
}>(), { canRename: true, canDelete: true, showSessions: true })

const emit = defineEmits<{
  startRename: []
  commitRename: [title: string]
  cancelRename: []
  edit: []
  cancelEdit: []
  save: []
  toggleDone: []
  openRun: [link: SessionLink]
  unlinkRun: [link: SessionLink]
  newSession: []
  startWithAi: []
  copyId: []
  makeSecret: []
  delete: []
  setProject: [projectId: string | null]
  setDueDate: [dueDate: string | null]
}>()

const { t } = useI18n()
const { runLabel } = useSessionText()

const isNote = computed(() => props.kind === 'note')
const note = computed(() => (isNote.value ? (props.item as Note) : null))
const todo = computed(() => (isNote.value ? null : (props.item as Todo)))
const body = computed(() => note.value?.content ?? todo.value?.text ?? '')

const heading = computed(
  () => note.value?.title.trim() || firstLine(body.value) || t('item.untitled'),
)

/** The todo's deadline, relative to today ("Due in 3 days", "Overdue by 2 days"). */
const due = computed(() => {
  const date = todo.value?.due_date
  const days = daysUntil(date, localYmd())
  if (!date || days == null) return null
  const label =
    days < 0 ? t('item.overdueDays', { n: -days }, -days)
    : days === 0 ? t('item.dueToday')
    : days === 1 ? t('item.dueTomorrow')
    : t('item.dueInDays', { n: days })
  // A finished todo is never late.
  const status = todo.value?.done ? 'later' : dueStatus(date, localYmd())
  return { label, status }
})

/** note: updated · N characters; todo: created · from <the session it was written in>. */
const meta = computed(() => {
  if (note.value) {
    const chars = [...note.value.content].length
    return [
      t('item.metaUpdated', { age: relativeAge(note.value.updated_at) }),
      t('item.metaChars', { n: chars }, chars),
    ].join(' · ')
  }
  const parts = [t('item.metaCreated', { age: relativeAge(props.item.created_at) })]
  const captured = props.links.find((l) => l.source === 'captured')
  if (captured) parts.push(t('item.metaFromSession', { name: runLabel(captured) }))
  return parts.join(' · ')
})

const metaTitle = computed(() => {
  const lines = [t('item.createdAt', { date: formatFullDate(props.item.created_at) })]
  if (note.value && note.value.updated_at !== note.value.created_at) {
    lines.push(t('item.updatedAt', { date: formatFullDate(note.value.updated_at) }))
  }
  return lines.join('\n')
})

const newSessionLabel = computed(() =>
  isNote.value ? t('item.newSessionNote') : t('item.newSessionTodo'),
)
</script>

<template>
  <!-- Two rows, so a long title can wrap instead of being cut: the title on
       top (up to 3 lines), the meta line and the actions under it. -->
  <div class="shrink-0 border-b border-border/60 px-5 pb-2 pt-2.5">
    <div class="flex items-start gap-3">
      <ListPaneButtons mode="show" />
      <div class="min-w-0 flex-1">
        <div class="flex min-w-0 items-center gap-1.5">
          <InlineRenameInput
            v-if="renaming && note && canRename"
            class="w-full text-title font-bold leading-snug"
            :value="note.title"
            :placeholder="t('item.titlePlaceholder')"
            @commit="emit('commitRename', $event)"
            @cancel="emit('cancelRename')"
          />
          <h1
            v-else
            class="min-w-0 line-clamp-3 break-words rounded px-0.5 -mx-0.5 text-title font-bold leading-snug"
            :class="[
              (!note || canRename) && 'cursor-text transition-colors hover:bg-accent/50',
              todo?.done && 'text-muted-foreground line-through decoration-muted-foreground/60',
            ]"
            :title="!note || canRename ? `${heading}\n${note ? t('item.renameHint') : t('item.editTitle')}` : heading"
            @click="note ? canRename && emit('startRename') : emit('edit')"
          >
            {{ heading }}
          </h1>
        </div>
      </div>
    </div>
    <div class="mt-1.5 flex flex-wrap items-center gap-x-3 gap-y-1.5">
      <p class="min-w-0 flex-1 basis-40 truncate text-xs text-muted-foreground" :title="metaTitle">
        {{ meta }}<template v-if="due">
          ·
          <span
            :class="{
              'font-medium text-destructive': due.status === 'overdue',
              'font-medium text-warning': due.status === 'today' || due.status === 'soon',
            }"
          >{{ due.label }}</span>
        </template>
      </p>
      <div class="ml-auto flex min-w-0 flex-wrap items-center justify-end gap-1.5">
        <!-- The project, like a Slack thread's; it decides what can be linked. -->
        <div v-if="projectOptions !== undefined" class="w-[11rem] min-w-[5.5rem] shrink">
          <ProjectSelectPure
            :model-value="item.project_id"
            :options="projectOptions"
            variant="outline"
            size="sm"
            @update:model-value="emit('setProject', $event)"
          />
        </div>
        <!-- A todo's deadline (× clears it). -->
        <div v-if="todo" class="flex w-[9.5rem] min-w-[7rem] shrink items-center">
          <DatePicker
            :model-value="todo.due_date ?? ''"
            size="sm"
            class="min-w-0 flex-1"
            :class="todo.due_date ? 'rounded-r-none' : ''"
            :placeholder="t('item.setDueDate')"
            @update:model-value="emit('setDueDate', $event || null)"
          />
          <button
            v-if="todo.due_date"
            type="button"
            class="flex h-8 w-7 shrink-0 cursor-pointer items-center justify-center rounded-r-md border border-l-0 border-border bg-background text-muted-foreground transition-colors hover:bg-accent hover:text-foreground"
            :title="t('item.clearDueDate')"
            :aria-label="t('item.clearDueDate')"
            @click="emit('setDueDate', null)"
          >
            <X class="h-3 w-3" :stroke-width="2" />
          </button>
        </div>
        <LinkedSessionsMenu
          v-if="showSessions"
          class="shrink-0"
          :links="links"
          :new-session-label="newSessionLabel"
          :new-session-hint="item.project_id ? t('item.newSessionHint') : t('item.needProject')"
          :can-new-session="!!item.project_id"
          @open-run="emit('openRun', $event)"
          @unlink-run="emit('unlinkRun', $event)"
          @new-session="emit('newSession')"
        />
        <div class="mx-0.5 h-4 w-px shrink-0 bg-border" aria-hidden="true" />

        <template v-if="editing">
          <Button variant="outline" size="sm" class="shrink-0" @click="emit('cancelEdit')">
            {{ t('common.cancel') }}
          </Button>
          <Button
            variant="primary"
            size="sm"
            class="shrink-0"
            :disabled="!canSave || saving"
            :title="'⌘/Ctrl+Enter'"
            @click="emit('save')"
          >
            {{ t('common.save') }}
          </Button>
        </template>
        <template v-else>
          <Button
            v-if="todo && !todo.done && canStartWithAi"
            variant="outline"
            size="icon"
            class="shrink-0"
            :title="t('focus.ai.start')"
            :aria-label="t('focus.ai.start')"
            @click="emit('startWithAi')"
          >
            <Rocket class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <Button
            v-if="todo"
            :variant="todo.done ? 'primary' : 'outline'"
            size="icon"
            class="shrink-0"
            :aria-pressed="todo.done"
            :title="todo.done ? t('item.markNotDone') : t('item.markDone')"
            :aria-label="todo.done ? t('item.markNotDone') : t('item.markDone')"
            @click="emit('toggleDone')"
          >
            <Check class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <Button
            variant="outline"
            size="icon"
            class="shrink-0"
            :title="t('item.editTitle')"
            :aria-label="t('item.edit')"
            @click="emit('edit')"
          >
            <Pencil class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <Button
            v-if="note"
            variant="outline"
            size="icon"
            class="shrink-0"
            :title="t('item.copyId')"
            :aria-label="t('item.copyId')"
            @click="emit('copyId')"
          >
            <component :is="copiedId ? Check : Copy" class="h-3.5 w-3.5" :stroke-width="1.75" />
          </Button>
          <DetailActionsMenu
            v-if="!note || canDelete || canMakeSecret"
            :copied-id="copiedId"
            :show-copy-id="!note"
            :show-delete="canDelete"
            @copy-id="emit('copyId')"
            @delete="emit('delete')"
          >
            <DropdownItem v-if="note && canMakeSecret" @click="emit('makeSecret')">
              <LockKeyhole class="h-3.5 w-3.5" :stroke-width="1.75" />
              {{ t('secretNotes.makeSecret.action') }}
            </DropdownItem>
          </DetailActionsMenu>
        </template>
      </div>
    </div>
  </div>
</template>
