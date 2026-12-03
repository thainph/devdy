<script setup lang="ts">
/**
 * One todo, read-only (mockup P21): title, due chip (red when overdue),
 * project chip and the note rendered as Markdown; a big Mark done (or Reopen)
 * at the bottom. "Edit" in the header opens the editor (P8); "⋯" holds Delete,
 * confirmed in a sheet. Full height like the editors.
 *
 * Mark done does not write here: the parent goes back to the list, where the
 * tick takes the usual undoable path (P14).
 */
import { computed, ref } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check, ChevronLeft, Pencil, RotateCcw, X } from 'lucide-vue-next'
import { Banner, Button } from '@/components/ui'
import { daysUntil } from '@/lib/todoDue'
import { splitTodoText } from '@/lib/remoteTodos'
import { useViewportShellStyle } from '../composables/useViewport'
import ControllerHeader from './ControllerHeader.vue'
import EditorConfirmSheet from './EditorConfirmSheet.vue'
import EditorHeaderActions from './EditorHeaderActions.vue'
import HeaderButton from './HeaderButton.vue'
import MarkdownBody from './MarkdownBody.vue'
import type { ProjectInfo, TodoInfo } from '../protocol'

const props = defineProps<{
  todo: TodoInfo
  projects: ProjectInfo[]
  /** Today as local `YYYY-MM-DD`. */
  today: string
  busy: boolean
  error: string | null
  renderText: (md: string) => string
  remove: (id: string) => Promise<boolean>
}>()

const emit = defineEmits<{
  back: []
  edit: []
  /** Tick it done (the list's undo toast takes it from there). */
  done: []
  reopen: []
  'clear-error': []
}>()

const { t, locale } = useI18n()
const shellStyle = useViewportShellStyle()

const parts = computed(() => splitTodoText(props.todo.text))
const project = computed(() =>
  props.todo.project_id ? props.projects.find((p) => p.id === props.todo.project_id)?.name ?? null : null,
)

function formatDay(ymd: string, weekday = false): string {
  const [y, m, d] = ymd.slice(0, 10).split('-').map(Number)
  if (!y || !m || !d) return ymd
  return new Date(y, m - 1, d).toLocaleDateString(locale.value, {
    ...(weekday ? { weekday: 'long' } : {}),
    day: '2-digit',
    month: '2-digit',
  })
}

/** "Overdue 1 day · 02/12" (red) / "Today · 15:00" / "Due Monday 08/12". */
const due = computed<{ label: string; late: boolean } | null>(() => {
  const date = props.todo.due_date
  const days = daysUntil(date, props.today)
  if (!date || days === null) return null
  const time = props.todo.due_time ? ` · ${props.todo.due_time.slice(0, 5)}` : ''
  if (props.todo.done) return { label: t('controller.todo.dueOn', { date: formatDay(date) }), late: false }
  if (days < 0) {
    return { label: `${t('controller.todo.overdueBy', { days: -days }, -days)} · ${formatDay(date)}`, late: true }
  }
  if (days === 0) return { label: `${t('controller.todo.dueToday')}${time}`, late: false }
  return { label: t('controller.todo.dueOn', { date: formatDay(date, true) }) + time, late: false }
})

const confirmingDelete = ref(false)
async function onDelete(): Promise<void> {
  if (props.busy) return
  const ok = await props.remove(props.todo.id)
  confirmingDelete.value = false
  if (ok) emit('back')
}

const CHIP = 'inline-flex h-7 items-center rounded-full border px-2.5 text-xs'
</script>

<template>
  <div class="app-shell relative flex min-h-0 flex-col bg-background text-foreground" :style="shellStyle">
    <ControllerHeader :title="t('controller.todo.title')">
      <template #leading>
        <HeaderButton class="-ml-1.5" :label="t('controller.data.back')" @click="emit('back')">
          <ChevronLeft class="h-5 w-5" :stroke-width="2" />
        </HeaderButton>
      </template>
      <Button variant="outline" size="sm" class="h-9 px-3" :disabled="busy" @click="emit('edit')">
        <Pencil class="h-3.5 w-3.5" :stroke-width="2" />
        {{ t('controller.todo.edit') }}
      </Button>
      <EditorHeaderActions
        no-save
        :saving="busy"
        :delete-label="t('controller.todo.sheet.delete')"
        @delete="confirmingDelete = true"
      />
    </ControllerHeader>

    <Banner v-if="error" tone="destructive" class="shrink-0 gap-2 rounded-none border-x-0 border-t-0 px-3 py-2 text-xs">
      {{ error }}
      <template #actions>
        <button
          class="shrink-0 cursor-pointer text-destructive"
          :title="t('controller.data.dismiss')"
          :aria-label="t('controller.data.dismiss')"
          @click="emit('clear-error')"
        >
          <X class="h-3.5 w-3.5" :stroke-width="2" />
        </button>
      </template>
    </Banner>

    <main class="flex-1 min-h-0 overflow-auto pt-3 pb-4">
      <h2
        class="px-4 pb-2 text-lg font-semibold leading-snug break-words"
        :class="todo.done && 'line-through text-muted-foreground'"
      >
        {{ parts.title }}
      </h2>
      <div v-if="due || project" class="flex flex-wrap gap-1.5 px-4 pb-3">
        <span
          v-if="due"
          :class="[CHIP, due.late ? 'border-destructive/45 text-destructive' : 'border-border text-muted-foreground']"
        >
          {{ due.label }}
        </span>
        <span v-if="project" :class="[CHIP, 'border-border text-muted-foreground']">{{ project }}</span>
      </div>
      <div class="border-t border-border/60 px-4 pt-3">
        <MarkdownBody v-if="parts.note" :source="parts.note" :render-text="renderText" />
        <p v-else class="text-sm text-subtle-foreground">{{ t('controller.todo.noNote') }}</p>
      </div>
    </main>

    <div class="shrink-0 border-t border-border/60 px-3 pt-2 pb-[max(0.75rem,env(safe-area-inset-bottom))]">
      <Button v-if="!todo.done" size="md" class="h-12 w-full text-base" :disabled="busy" @click="emit('done')">
        <Check class="h-4 w-4" :stroke-width="2.5" />
        {{ t('controller.todo.markDone') }}
      </Button>
      <Button v-else variant="outline" size="md" class="h-12 w-full text-base" :disabled="busy" @click="emit('reopen')">
        <RotateCcw class="h-4 w-4" :stroke-width="2" />
        {{ t('controller.todo.reopen') }}
      </Button>
    </div>

    <EditorConfirmSheet
      :open="confirmingDelete"
      :title="t('controller.todo.sheet.deleteTitle')"
      :body="t('controller.todo.sheet.deleteBody', { title: parts.title })"
      :confirm-label="t('controller.todo.sheet.deleteConfirm')"
      :cancel-label="t('controller.data.cancel')"
      :busy="busy"
      trash
      @confirm="onDelete"
      @cancel="confirmingDelete = false"
    />
  </div>
</template>
