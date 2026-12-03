<script setup lang="ts">
/**
 * Todo screen of the phone Controller (spec §2.B1): a project filter, a
 * search, an Active / Done switch, open todos grouped Overdue / Today /
 * Upcoming / No due date and a circle that toggles done. Tapping a row (or the
 * floating +) asks the parent to open the full-height todo editor.
 *
 * Ticking an open todo done is held back for a few seconds (P14): the row stays,
 * dimmed and struck through, and a "Done · Undo" toast floats over the list;
 * only then is `complete` emitted. Leaving the screen, or the app going to the
 * background (a phone may kill it there), sends it right away.
 *
 * Backend-agnostic like the other controller views: the list comes in as a
 * prop; `toggle` / `refresh` / `open` go out as events. The filter, search and
 * Active / Done switch are models owned by the parent, so they survive a trip
 * to the editor and back.
 */
import { computed, onBeforeUnmount, onMounted, ref, shallowRef } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check } from 'lucide-vue-next'
import { localYmd } from '@/lib/todoDue'
import {
  countTodos,
  doneTodos,
  filterByProject,
  groupOpenTodos,
  searchTodos,
  splitTodoText,
  todoGroup,
  type TodoTab,
} from '@/lib/remoteTodos'
import { createDoneQueue, type PendingDone } from '@/lib/remoteTodoUndo'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import FabButton from './FabButton.vue'
import GlobalToast from './GlobalToast.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import type { ProjectInfo, TodoInfo } from '../protocol'

const props = defineProps<{
  /** null until the Host's first `todo_list`. */
  todos: TodoInfo[] | null
  projects: ProjectInfo[]
  /** The last refused write, already translated. */
  error: string | null
  /** The list request failed (refused / no answer). */
  failed?: boolean
}>()

const emit = defineEmits<{
  /** Reopen a done todo. */
  toggle: [id: string]
  /** Tick an open todo done (the parent sends it only if it is still open). */
  complete: [id: string]
  refresh: []
  /** Open the editor on this todo, or on a new one (null). */
  open: [todo: TodoInfo | null]
  'clear-error': []
}>()

const { t, locale } = useI18n()

/** Project filter ('' = every project), picked in the tab header. */
const projectFilter = defineModel<string>('projectId', { required: true })
const tab = defineModel<TodoTab>('tab', { required: true })
const query = defineModel<string>('query', { required: true })
// The phone's local calendar date. Re-read every minute and whenever the app
// comes back to the foreground, so a screen left open past midnight (or a
// phone woken the next morning) regroups Today / Overdue on its own.
const today = ref(localYmd())
function refreshToday(): void {
  const now = localYmd()
  if (now !== today.value) today.value = now
}
function onVisibility(): void {
  if (document.visibilityState === 'visible') refreshToday()
  else doneQueue.flush()
}
function onPageHide(): void {
  doneQueue.flush()
}
let tick: ReturnType<typeof setInterval> | null = null

onMounted(() => {
  refreshToday()
  tick = setInterval(refreshToday, 60_000)
  document.addEventListener('visibilitychange', onVisibility)
  window.addEventListener('pagehide', onPageHide)
  emit('refresh')
})
// ── Done · Undo (P14) ───────────────────────────────────────────────────────
const pendingDone = shallowRef<PendingDone | null>(null)
const doneQueue = createDoneQueue({
  commit: (id) => emit('complete', id),
  onChange: (p) => (pendingDone.value = p),
})
const doneToast = computed(() =>
  pendingDone.value ? t('controller.todo.doneToast', { title: pendingDone.value.title }) : null,
)

/** The open row's circle: tick it done (undoable), or untick the pending one. */
function tickOpen(todo: TodoInfo): void {
  if (pendingDone.value?.id === todo.id) doneQueue.undo()
  else doneQueue.mark({ id: todo.id, title: splitTodoText(todo.text).title })
}

/** Opening a todo sends a pending tick first, so the editor sees it done. */
function openTodo(todo: TodoInfo | null): void {
  doneQueue.flush()
  emit('open', todo)
}

onBeforeUnmount(() => {
  doneQueue.flush()
  if (tick) clearInterval(tick)
  document.removeEventListener('visibilitychange', onVisibility)
  window.removeEventListener('pagehide', onPageHide)
})

const projectNames = computed(() => new Map(props.projects.map((p) => [p.id, p.name])))

const searching = computed(() => query.value.trim().length > 0)
const scoped = computed(() =>
  searchTodos(filterByProject(props.todos ?? [], projectFilter.value || null), query.value),
)
const counts = computed(() => countTodos(scoped.value))
const groups = computed(() => groupOpenTodos(scoped.value, today.value))
const finished = computed(() => doneTodos(scoped.value))
const isEmpty = computed(() => (tab.value === 'active' ? groups.value.length === 0 : finished.value.length === 0))

function formatDay(ymd: string): string {
  const [y, m, d] = ymd.split('-').map(Number)
  if (!y || !m || !d) return ymd
  return new Date(y, m - 1, d).toLocaleDateString(locale.value, { day: '2-digit', month: '2-digit' })
}

/** The due chip of a row: text + tone. */
function dueChip(todo: TodoInfo): { label: string; tone: string } | null {
  if (!todo.due_date) return null
  if (todo.done) return { label: formatDay(todo.due_date), tone: 'muted' }
  switch (todoGroup(todo, today.value)) {
    case 'overdue':
      return { label: t('controller.todo.dueOn', { date: formatDay(todo.due_date) }), tone: 'red' }
    case 'today':
      return { label: t('controller.todo.dueToday'), tone: 'amber' }
    default:
      return { label: formatDay(todo.due_date), tone: 'muted' }
  }
}

const CHIP_TONES: Record<string, string> = {
  red: 'border-destructive/40 bg-destructive/10 text-destructive',
  amber: 'border-warning/40 bg-warning/10 text-warning',
  muted: 'border-border bg-secondary text-muted-foreground',
}

</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">

    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <SearchField
      v-model="query"
      :placeholder="t('controller.todo.searchPlaceholder')"
      :clear-label="t('controller.todo.clearSearch')"
    />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-3 pb-24">
      <!-- Active / Done -->
      <div class="ui-segmented mb-3 flex gap-1 rounded-lg border border-border bg-card p-0.5">
        <button
          v-for="key in (['active', 'done'] as const)"
          :key="key"
          class="flex-1 rounded-md px-2 py-1.5 text-xs transition-colors cursor-pointer"
          :class="tab === key ? 'is-active bg-secondary font-semibold text-foreground' : 'text-muted-foreground'"
          @click="tab = key"
        >
          {{ t(`controller.todo.${key}`, { count: counts[key] }) }}
        </button>
      </div>

      <ListState
        :failed="todos === null && failed"
        :loading="todos === null"
        :empty="isEmpty"
        :empty-text="
          searching
            ? t('controller.todo.noResults')
            : tab === 'active'
              ? t('controller.todo.empty')
              : t('controller.todo.emptyDone')
        "
        @retry="emit('refresh')"
      >
        <template v-if="tab === 'active'">
          <section v-for="g in groups" :key="g.key" class="mb-3">
            <h2 class="mb-1.5 px-0.5 text-2xs font-medium uppercase tracking-wider text-muted-foreground">
              {{ t(`controller.todo.groups.${g.key}`) }}
            </h2>
            <div class="ui-card overflow-hidden rounded-xl border border-border bg-card">
              <div
                v-for="todo in g.todos"
                :key="todo.id"
                class="flex items-start gap-2.5 px-3 py-2.5 border-b border-border/60 last:border-b-0 cursor-pointer transition-opacity hover:bg-accent/50 active:bg-accent"
                :class="pendingDone?.id === todo.id && 'opacity-50'"
                @click="openTodo(todo)"
              >
                <!-- ::before pads the 20px circle to a 44px touch target. -->
                <button
                  type="button"
                  class="relative mt-0.5 grid h-5 w-5 shrink-0 place-items-center rounded-full border-2 transition-colors cursor-pointer before:absolute before:-inset-3"
                  :class="
                    pendingDone?.id === todo.id
                      ? 'border-success bg-success text-success-foreground'
                      : 'border-foreground/30 hover:border-success'
                  "
                  :title="pendingDone?.id === todo.id ? t('controller.todo.undo') : t('controller.todo.markDone')"
                  :aria-label="pendingDone?.id === todo.id ? t('controller.todo.undo') : t('controller.todo.markDone')"
                  :aria-pressed="pendingDone?.id === todo.id"
                  @click.stop="tickOpen(todo)"
                >
                  <Check v-if="pendingDone?.id === todo.id" class="h-3 w-3" :stroke-width="3" />
                </button>
                <div
                  class="min-w-0 flex-1 rounded-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                  role="button"
                  tabindex="0"
                  @keydown.enter.prevent="openTodo(todo)"
                  @keydown.space.prevent="openTodo(todo)"
                >
                  <p
                    class="text-sm font-medium break-words"
                    :class="pendingDone?.id === todo.id && 'line-through text-muted-foreground'"
                  >{{ splitTodoText(todo.text).title }}</p>
                  <p v-if="splitTodoText(todo.text).note" class="mt-0.5 truncate text-xs text-muted-foreground">
                    {{ splitTodoText(todo.text).note }}
                  </p>
                  <div
                    v-if="dueChip(todo) || (todo.project_id && projectNames.get(todo.project_id))"
                    class="mt-1 flex flex-wrap gap-1"
                  >
                    <span
                      v-if="dueChip(todo)"
                      class="rounded-full border px-1.5 py-px text-2xs"
                      :class="CHIP_TONES[dueChip(todo)!.tone]"
                    >
                      {{ dueChip(todo)!.label }}
                    </span>
                    <span
                      v-if="todo.project_id && projectNames.get(todo.project_id)"
                      class="rounded-full border px-1.5 py-px text-2xs"
                      :class="CHIP_TONES.muted"
                    >
                      {{ projectNames.get(todo.project_id) }}
                    </span>
                  </div>
                </div>
              </div>
            </div>
          </section>
        </template>

        <div v-else class="ui-card overflow-hidden rounded-xl border border-border bg-card">
          <div
            v-for="todo in finished"
            :key="todo.id"
            class="flex items-start gap-2.5 px-3 py-2.5 border-b border-border/60 last:border-b-0 cursor-pointer hover:bg-accent/50 active:bg-accent"
            @click="openTodo(todo)"
          >
            <button
              type="button"
              class="relative mt-0.5 grid h-5 w-5 shrink-0 place-items-center rounded-full border-2 border-success bg-success text-meta font-black text-success-foreground cursor-pointer before:absolute before:-inset-3"
              :title="t('controller.todo.markOpen')"
              :aria-label="t('controller.todo.markOpen')"
              @click.stop="emit('toggle', todo.id)"
            >
              ✓
            </button>
            <div
              class="min-w-0 flex-1 rounded-sm focus:outline-none focus-visible:ring-2 focus-visible:ring-ring"
              role="button"
              tabindex="0"
              @keydown.enter.prevent="openTodo(todo)"
              @keydown.space.prevent="openTodo(todo)"
            >
              <p class="text-sm text-muted-foreground line-through break-words">{{ splitTodoText(todo.text).title }}</p>
              <div v-if="todo.project_id && projectNames.get(todo.project_id)" class="mt-1 flex flex-wrap gap-1">
                <span class="rounded-full border px-1.5 py-px text-2xs" :class="CHIP_TONES.muted">
                  {{ projectNames.get(todo.project_id) }}
                </span>
              </div>
            </div>
          </div>
        </div>
      </ListState>
    </main>

    <!-- The toast floats over the list itself; the FAB steps aside meanwhile. -->
    <GlobalToast
      :notice="doneToast"
      :action-label="t('controller.todo.undo')"
      persistent
      @action="doneQueue.undo()"
      @clear="doneQueue.flush()"
    />
    <FabButton
      v-if="!pendingDone"
      :label="t('controller.todo.add')"
      @click="openTodo(null)"
    />
  </div>
</template>
