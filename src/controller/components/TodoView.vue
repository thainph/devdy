<script setup lang="ts">
/**
 * Todo screen of the phone Controller (spec §2.B1, mockup P21): a filter
 * Today (overdue first, then due today) · Next (later or no due date) · Done,
 * with counts and kept on this device by the parent; a search; and a circle
 * that ticks a todo done. Tapping a row asks the parent to open its read-only
 * detail; the floating + asks the parent for a new todo (it picks the project
 * first). Every project at once, one collapsible group per project (overdue
 * count in its pill), the todos of no project last; collapsed groups are kept
 * on this device.
 *
 * Ticking an open todo done is held back for a few seconds (P14): the row stays,
 * dimmed and struck through, and a "Done · Undo" toast floats over the list;
 * only then is `complete` emitted. Leaving the screen, or the app going to the
 * background (a phone may kill it there), sends it right away. The detail's
 * "Mark done" comes back here as `tickRequest` and takes the same path.
 *
 * Backend-agnostic like the other controller views: the list comes in as a
 * prop; `toggle` / `refresh` / `open` / `create` go out as events. The filter
 * and search are models owned by the parent, so they survive a trip to the
 * detail or the editor and back.
 */
import { computed, onBeforeUnmount, onMounted, ref, shallowRef, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check, ChevronRight, FileText } from 'lucide-vue-next'
import { daysUntil, localYmd } from '@/lib/todoDue'
import {
  TODO_FILTERS,
  searchTodos,
  splitTodoText,
  todoFilterCounts,
  todoGroup,
  todosIn,
  type TodoFilter,
} from '@/lib/remoteTodos'
import { createDoneQueue, type PendingDone } from '@/lib/remoteTodoUndo'
import { groupByProject } from '@/lib/remoteProjectGroups'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ProjectGroupSection from './ProjectGroupSection.vue'
import { useCollapsedGroups } from '../composables/useCollapsedGroups'
import CountFilter, { type CountFilterOption } from './CountFilter.vue'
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
  /** A todo the detail asked to tick done (through the undo toast here). */
  tickRequest?: PendingDone | null
}>()

const emit = defineEmits<{
  /** Reopen a done todo. */
  toggle: [id: string]
  /** Tick an open todo done (the parent sends it only if it is still open). */
  complete: [id: string]
  refresh: []
  /** Open this todo's detail. */
  open: [todo: TodoInfo]
  /** Open the editor on a new todo. */
  create: []
  /** `tickRequest` was taken. */
  'tick-taken': []
  'clear-error': []
}>()

const { t, locale } = useI18n()

const filter = defineModel<TodoFilter>('filter', { required: true })
const query = defineModel<string>('query', { required: true })
// The phone's local calendar date. Re-read every minute and whenever the app
// comes back to the foreground, so a screen left open past midnight (or a
// phone woken the next morning) regroups Today / Next on its own.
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

/** Opening a todo sends a pending tick first, so the detail sees it done. */
function openTodo(todo: TodoInfo): void {
  doneQueue.flush()
  emit('open', todo)
}
function createTodo(): void {
  doneQueue.flush()
  emit('create')
}

// "Mark done" from the detail: the same undoable tick, here on the list.
watch(
  () => props.tickRequest,
  (req) => {
    if (!req) return
    emit('tick-taken')
    doneQueue.mark(req)
  },
  { immediate: true },
)

onBeforeUnmount(() => {
  doneQueue.flush()
  if (tick) clearInterval(tick)
  document.removeEventListener('visibilitychange', onVisibility)
  window.removeEventListener('pagehide', onPageHide)
})

const searching = computed(() => query.value.trim().length > 0)
const scoped = computed(() => searchTodos(props.todos ?? [], query.value))
const rows = computed(() => todosIn(scoped.value, filter.value, today.value))

const collapsed = useCollapsedGroups('devdy.controller.todo.collapsed')
const groups = computed(() =>
  groupByProject(rows.value, (todo) => todo.project_id, props.projects).map((g) => ({
    ...g,
    name: g.kind === 'none' ? t('controller.groups.noProject') : g.label,
    overdue: g.items.filter(late).length,
  })),
)

const filterOptions = computed<CountFilterOption<TodoFilter>[]>(() => {
  const counts = props.todos ? todoFilterCounts(scoped.value, today.value) : null
  return TODO_FILTERS.map((value) => ({
    value,
    label: t(`controller.todo.filter.${value}`),
    count: counts ? counts[value] : null,
    tone: value === 'today' ? 'warning' : undefined,
  }))
})

function formatDay(ymd: string, weekday = false): string {
  const [y, m, d] = ymd.slice(0, 10).split('-').map(Number)
  if (!y || !m || !d) return ymd
  return new Date(y, m - 1, d).toLocaleDateString(locale.value, {
    ...(weekday ? { weekday: 'long' } : {}),
    day: '2-digit',
    month: '2-digit',
  })
}

/** Overdue (not done): its subtitle reads in red. */
function late(todo: TodoInfo): boolean {
  return !todo.done && todoGroup(todo, today.value) === 'overdue'
}

/** "Overdue 1 day" / "Today 15:00" / "Monday 08/12" / "No due date" / "Done 01/12". */
function sub(todo: TodoInfo): string {
  const parts: string[] = []
  if (todo.done) {
    parts.push(todo.completed_at ? t('controller.todo.doneOn', { date: formatDay(todo.completed_at) }) : t('controller.todo.doneNoDate'))
  } else if (!todo.due_date || todoGroup(todo, today.value) === 'none') {
    parts.push(t('controller.todo.groups.none'))
  } else {
    const days = daysUntil(todo.due_date, today.value) ?? 0
    if (days < 0) parts.push(t('controller.todo.overdueBy', { days: -days }, -days))
    else if (days === 0) parts.push(todo.due_time ? `${t('controller.todo.dueToday')} ${todo.due_time.slice(0, 5)}` : t('controller.todo.dueToday'))
    else parts.push(formatDay(todo.due_date, true))
  }
  return parts.join(' · ')
}

const emptyText = computed(() => {
  if (searching.value) return t('controller.todo.noResults')
  return t(`controller.todo.empty.${filter.value}`)
})
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">

    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <CountFilter v-model="filter" :options="filterOptions" :label="t('controller.todo.filterLabel')" />

    <SearchField
      v-model="query"
      :placeholder="t('controller.todo.searchPlaceholder')"
      :clear-label="t('controller.todo.clearSearch')"
    />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-1 pb-24">
      <ListState
        :failed="todos === null && failed"
        :loading="todos === null"
        :empty="!rows.length"
        :empty-text="emptyText"
        @retry="emit('refresh')"
      >
        <ProjectGroupSection
          v-for="g in groups"
          :key="g.key"
          :group-key="g.key"
          :label="g.name"
          :count="g.items.length"
          :pill="g.overdue ? t('controller.groups.overdue', { n: g.overdue }) : null"
          :special="g.kind !== 'project'"
          :collapsed="collapsed.isCollapsed(g.key)"
          @toggle="collapsed.toggle(g.key)"
        >
          <div class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/60">
            <div
              v-for="todo in g.items"
              :key="todo.id"
              class="flex min-h-14 items-start gap-2.5 px-3 py-2.5 cursor-pointer transition-opacity hover:bg-accent/50 active:bg-accent"
              :class="pendingDone?.id === todo.id && 'opacity-50'"
              @click="openTodo(todo)"
            >
              <!-- ::before pads the 22px circle to a 44px touch target. -->
              <button
                v-if="todo.done"
                type="button"
                class="relative mt-px grid h-[22px] w-[22px] shrink-0 place-items-center rounded-full border-2 border-success bg-success text-success-foreground cursor-pointer before:absolute before:-inset-3"
                :title="t('controller.todo.markOpen')"
                :aria-label="t('controller.todo.markOpen')"
                @click.stop="emit('toggle', todo.id)"
              >
                <Check class="h-3 w-3" :stroke-width="3" />
              </button>
              <button
                v-else
                type="button"
                class="relative mt-px grid h-[22px] w-[22px] shrink-0 place-items-center rounded-full border-2 transition-colors cursor-pointer before:absolute before:-inset-3"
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
                  :class="(todo.done || pendingDone?.id === todo.id) && 'line-through text-muted-foreground'"
                >{{ splitTodoText(todo.text).title }}</p>
                <p class="mt-0.5 flex min-w-0 items-center gap-1 text-xs" :class="late(todo) ? 'text-destructive' : 'text-muted-foreground'">
                  <span class="truncate">{{ sub(todo) }}</span>
                  <FileText
                    v-if="splitTodoText(todo.text).note"
                    class="h-3 w-3 shrink-0"
                    :stroke-width="2"
                    :aria-label="t('controller.todo.hasNote')"
                  />
                </p>
              </div>
              <ChevronRight class="mt-0.5 h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
            </div>
          </div>
        </ProjectGroupSection>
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
      @click="createTodo"
    />
  </div>
</template>
