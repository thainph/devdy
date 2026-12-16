<script setup lang="ts">
// "Insert Slack thread / note / todo" picker for the chat composer — the
// sibling of the saved-prompt dropdown (RunView, BookMarked icon), built on the
// same DropdownMenu. Picking an item does NOT paste its content: it emits a
// one-line reference — `[Slack] <title> (id: …)`, `[Note] <title> (id: …)`, or
// `[Todo] (id: …)` — and the AI resolves the id through the devdy MCP tools when
// it needs more.
//
// The host inserts the emitted text at the caret (same contract as a saved
// prompt: own line, focus, never sends). The picked item is also reported
// (`picked`) so the host can link it to its session.
//
// Props-only: the rows come in (`threads` / `notes` / `todos`) and `opened`
// asks the host to refresh them — the desktop's CapturePicker feeds it from
// its stores, the Remote Control web client from the Host's lists.
//
// A segmented All | Slack | Note | Todo filter (remembered in
// localStorage) narrows the kind; todos show open ones unless "Show done" is on.
// Rows: the run's project first, then the rest; newest first. The search box
// filters title / channel / workspace / thread preview / note body / todo text; ↑ ↓ move, Enter inserts.
// Each row is one line (kind icon, title, short age; Slack rows not yet `ready`
// carry their status mark); the active item's details and first lines are
// previewed below the list, like the saved-prompt picker.
import { computed, nextTick, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { Check, Inbox, ListTodo, Search, Slack, StickyNote } from 'lucide-vue-next'
import { Button, DropdownMenu, SegmentedControl, type SegmentedOption } from '@/components/ui'
import { linkReference, type LinkKind } from '@/lib/linkReference'
import SlackStatusIcon from '@/components/slack/SlackStatusIcon.vue'
import { firstLine, relativeAge } from '@/lib/itemText'
import type { SlackThreadSummary } from '@/stores/slackThreads'
import type { Note } from '@/stores/notes'
import type { Todo } from '@/stores/todos'

/** A note row: what the picker reads of a note. */
export type CaptureNote = Pick<Note, 'id' | 'title' | 'content' | 'project_id' | 'updated_at'>
/** A todo row: what the picker reads of a todo. */
export type CaptureTodo = Pick<Todo, 'id' | 'text' | 'done' | 'project_id' | 'created_at'>

const props = defineProps<{
  threads: readonly SlackThreadSummary[]
  notes: readonly CaptureNote[]
  todos: readonly CaptureTodo[]
  /** The run's project: its items are listed first. */
  projectId?: string | null
  disabled?: boolean
}>()

const emit = defineEmits<{
  /** The reference text to insert into the composer. */
  insert: [text: string]
  /** The picked item (after `insert`). */
  picked: [target: { kind: LinkKind; id: string }]
  /** The menu opened (refresh the rows) or closed. */
  'update:open': [open: boolean]
}>()

type PickKind = 'slack' | 'note' | 'todo'
type Filter = 'all' | PickKind
const FILTER_STORAGE_KEY = 'devdy.capturePicker.filter'
const FILTERS: Filter[] = ['all', 'slack', 'note', 'todo']
const KIND_ICON = { slack: Slack, note: StickyNote, todo: ListTodo } as const

function loadFilter(): Filter {
  try {
    const v = localStorage.getItem(FILTER_STORAGE_KEY)
    return FILTERS.includes(v as Filter) ? (v as Filter) : 'all'
  } catch {
    return 'all'
  }
}

/** One row of any kind; `reference` is what gets inserted. */
interface PickItem {
  key: string
  kind: PickKind
  /** The thread / note / todo id. */
  id: string
  title: string
  /** Short age shown at the row's end. */
  age: string
  /** Preview footer: the source line (channel, files, status) before the age. */
  meta: string
  /** Preview footer: the body excerpt. */
  body: string
  projectId: string | null
  /** ISO time the "newest first" order uses. */
  sortAt: string
  /** Lower-cased text the search box matches. */
  hay: string
  done: boolean
  /** Inserted as-is. */
  reference: string
  /** Slack only: the thread, for its status mark. */
  thread?: SlackThreadSummary
}

const { t } = useI18n()

const open = ref(false)
const query = ref('')
const filter = ref<Filter>(loadFilter())
const filterOptions = computed<SegmentedOption<Filter>[]>(() =>
  FILTERS.map((f) => ({ value: f, label: t(`capture.picker.${f}`), icon: f === 'all' ? undefined : KIND_ICON[f] })),
)
/** Todos: open ones only unless this is on. */
const showDone = ref(false)
const active = ref(0)
const searchEl = ref<HTMLInputElement | null>(null)
const rowEls = ref<HTMLButtonElement[]>([])

// ── Rows per kind ───────────────────────────────────────────────────────────

function slackItem(th: SlackThreadSummary): PickItem {
  const title = th.title.trim() || t('slackThread.untitled')
  const channel = th.channel ? `#${th.channel}` : th.channelId ? `#${th.channelId}` : ''
  const meta = [channel]
  if (th.fileCount > 0) meta.push(`📎${th.fileCount}`)
  return {
    key: `slack:${th.id}`,
    id: th.id,
    kind: 'slack',
    title,
    age: relativeAge(th.updatedAt),
    meta: meta.filter(Boolean).join(' · '),
    body: th.preview.trim(),
    projectId: th.projectId,
    sortAt: th.updatedAt,
    hay: `${th.title}\n${th.channel ?? ''}\n${th.workspace ?? ''}\n${th.preview}`.toLowerCase(),
    done: false,
    reference: reference('slack', th.id, title),
    thread: th,
  }
}

function noteItem(n: CaptureNote): PickItem {
  const title = n.title.trim() || firstLine(n.content) || t('item.untitled')
  return {
    key: `note:${n.id}`,
    id: n.id,
    kind: 'note',
    title,
    age: relativeAge(n.updated_at),
    meta: '',
    body: n.content.trim(),
    projectId: n.project_id,
    sortAt: n.updated_at,
    hay: `${n.title}\n${n.content}`.toLowerCase(),
    done: false,
    reference: reference('note', n.id, title),
  }
}

function todoItem(x: CaptureTodo): PickItem {
  const title = firstLine(x.text) || t('item.untitled')
  return {
    key: `todo:${x.id}`,
    id: x.id,
    kind: 'todo',
    title,
    age: relativeAge(x.created_at),
    meta: x.done ? t('item.statusDone') : '',
    body: x.text.trim(),
    projectId: x.project_id,
    sortAt: x.created_at,
    hay: x.text.toLowerCase(),
    done: x.done,
    reference: reference('todo', x.id),
  }
}

/** The one-line reference the AI gets: kind, title (none for a todo), id. */
const reference = linkReference

// ── Filtering / grouping ────────────────────────────────────────────────────

const allItems = computed<PickItem[]>(() => [
  ...props.threads.map(slackItem),
  ...props.notes.map(noteItem),
  ...props.todos.map(todoItem),
])

/** The current kind, before the search: what "nothing here yet" is judged on. */
const ofFilter = computed(() =>
  allItems.value.filter((it) => {
    if (filter.value !== 'all' && it.kind !== filter.value) return false
    if (it.kind === 'todo' && it.done && !showDone.value) return false
    return true
  }),
)

const filtered = computed(() => {
  const q = query.value.trim().toLowerCase()
  return q ? ofFilter.value.filter((it) => it.hay.includes(q)) : ofFilter.value
})

const byNewest = (a: PickItem, b: PickItem) => b.sortAt.localeCompare(a.sortAt)

/** "This project" first (only when the run has one), then everything else. */
const groups = computed(() => {
  const pid = props.projectId || null
  const mine = pid ? filtered.value.filter((it) => it.projectId === pid).sort(byNewest) : []
  const rest = filtered.value.filter((it) => !pid || it.projectId !== pid).sort(byNewest)
  const out: { key: string; label: string | null; items: PickItem[] }[] = []
  if (mine.length) out.push({ key: 'mine', label: t('capture.picker.thisProject'), items: mine })
  if (rest.length) {
    out.push({
      key: 'rest',
      // A heading only helps when there are two groups to tell apart.
      label: mine.length ? t('capture.picker.otherProjects') : null,
      items: rest,
    })
  }
  return out
})

/** Flat order of the rendered rows, for keyboard navigation. */
const flat = computed(() => groups.value.flatMap((g) => g.items))

const activeItem = computed(() => flat.value[active.value] ?? null)

/** "Nothing here yet" for the current kind. */
const emptyText = computed(() => {
  switch (filter.value) {
    case 'slack':
      return t('slackThread.sidebar.emptyAny')
    case 'note':
      return t('item.emptyNote')
    case 'todo':
      return t('item.emptyTodo')
    default:
      return t('capture.picker.empty')
  }
})

const showDoneToggle = computed(() => filter.value === 'all' || filter.value === 'todo')

function pick(it: PickItem) {
  emit('insert', it.reference)
  emit('picked', { kind: it.kind, id: it.id })
}

function setFilter(next: Filter) {
  filter.value = next
  try {
    localStorage.setItem(FILTER_STORAGE_KEY, next)
  } catch {
    /* storage unavailable */
  }
  nextTick(() => searchEl.value?.focus())
}

function toggleShowDone() {
  showDone.value = !showDone.value
  nextTick(() => searchEl.value?.focus())
}

function onOpenChange(value: boolean) {
  open.value = value
  emit('update:open', value)
  if (!value) return
  query.value = ''
  active.value = 0
  nextTick(() => searchEl.value?.focus())
}

// Rows are clicked programmatically on Enter so the DropdownMenu's own
// click-to-close runs exactly as for a mouse pick.
function onSearchKeydown(e: KeyboardEvent) {
  if (e.isComposing || e.keyCode === 229) return
  const n = flat.value.length
  if (e.key === 'ArrowDown' && n) {
    e.preventDefault()
    active.value = (active.value + 1) % n
  } else if (e.key === 'ArrowUp' && n) {
    e.preventDefault()
    active.value = (active.value - 1 + n) % n
  } else if (e.key === 'Enter' && n) {
    e.preventDefault()
    rowEls.value[active.value]?.click()
  }
}

watch([query, filter, showDone], () => {
  active.value = 0
})
watch(active, (i) => {
  rowEls.value[i]?.scrollIntoView({ block: 'nearest' })
})

</script>

<template>
  <DropdownMenu align="left" class="shrink-0" @update:open="onOpenChange">
    <template #trigger>
      <Button
        variant="ghost"
        size="icon"
        class="shrink-0"
        :disabled="disabled"
        :title="t('capture.picker.title')"
        :aria-label="t('capture.picker.title')"
      >
        <Inbox class="h-3.5 w-3.5" :stroke-width="1.75" />
      </Button>
    </template>

    <div class="w-96 max-w-[calc(100vw-1rem)]">
      <!-- Kind filter (+ done toggle on the same line) and search. Clicks stop
           here so they don't close the menu. -->
      <div class="mb-1 space-y-1" @click.stop>
        <div class="flex items-center gap-2">
          <SegmentedControl
            :model-value="filter"
            :options="filterOptions"
            class="min-w-0 flex-1"
            @update:model-value="setFilter"
          />
          <!-- Todos: open ones by default; done ones on request. -->
          <button
            v-if="showDoneToggle"
            type="button"
            class="flex shrink-0 cursor-pointer items-center gap-1.5 px-0.5 text-meta text-muted-foreground hover:text-foreground"
            :title="t('capture.picker.showDone')"
            :aria-label="t('capture.picker.showDone')"
            :aria-pressed="showDone"
            @click="toggleShowDone"
          >
            <span
              class="flex h-3 w-3 items-center justify-center rounded-[3px] border transition-colors"
              :class="showDone ? 'bg-primary border-primary text-primary-foreground' : 'border-muted-foreground/40'"
            >
              <Check v-if="showDone" class="h-2 w-2" :stroke-width="3" />
            </span>
            {{ t('item.statusDone') }}
          </button>
        </div>
        <div class="relative">
          <Search
            class="pointer-events-none absolute left-2 top-1/2 h-3.5 w-3.5 -translate-y-1/2 text-muted-foreground"
            :stroke-width="1.75"
          />
          <input
            ref="searchEl"
            v-model="query"
            type="text"
            class="h-8 w-full rounded border border-border bg-background pl-7 pr-2 text-xs text-foreground outline-none focus:ring-1 focus:ring-ring"
            :placeholder="t('capture.picker.search')"
            @keydown="onSearchKeydown"
          >
        </div>
      </div>

      <div class="max-h-[min(24rem,calc(100vh-16rem))] overflow-y-auto">
        <p
          v-if="ofFilter.length === 0"
          class="px-2.5 py-4 text-center text-meta text-muted-foreground"
          @click.stop
        >
          {{ emptyText }}
        </p>
        <p
          v-else-if="flat.length === 0"
          class="px-2.5 py-4 text-center text-meta text-muted-foreground"
          @click.stop
        >
          {{ t('item.noResults') }}
        </p>
        <template v-for="group in groups" v-else :key="group.key">
          <div
            v-if="group.label"
            class="px-2 pb-0.5 pt-1.5 text-2xs font-medium uppercase tracking-wider text-subtle-foreground"
            @click.stop
          >
            {{ group.label }}
          </div>
          <button
            v-for="it in group.items"
            :key="it.key"
            :ref="(el) => { if (el) rowEls[flat.indexOf(it)] = el as HTMLButtonElement }"
            type="button"
            class="flex w-full cursor-pointer items-center gap-2 rounded px-2 py-1 text-left transition-colors"
            :class="flat[active] === it ? 'bg-accent' : 'hover:bg-accent'"
            @mouseenter="active = flat.indexOf(it)"
            @click="pick(it)"
          >
            <component
              :is="KIND_ICON[it.kind]"
              class="h-3.5 w-3.5 shrink-0 text-muted-foreground"
              :stroke-width="1.75"
            />
            <span
              class="min-w-0 flex-1 truncate text-body text-popover-foreground"
              :class="it.done && 'text-muted-foreground line-through'"
            >{{ it.title }}</span>
            <SlackStatusIcon
              v-if="it.thread && it.thread.fetchStatus !== 'ready'"
              :thread="it.thread"
            />
            <span class="shrink-0 text-2xs tabular-nums text-muted-foreground">{{ it.age }}</span>
          </button>
        </template>
      </div>

      <!-- The active item's source line + first lines; fixed 1 + 2-line height
           so the panel doesn't jump as the selection moves. -->
      <div
        v-if="activeItem"
        class="mt-1 border-t border-border px-2 pt-1 text-meta text-muted-foreground"
        @click.stop
      >
        <div class="flex min-w-0 items-center gap-1.5 truncate text-2xs">
          <component :is="KIND_ICON[activeItem.kind]" class="h-3 w-3 shrink-0" :stroke-width="1.75" />
          <span class="truncate">{{ [activeItem.meta, activeItem.age].filter(Boolean).join(' · ') }}</span>
        </div>
        <p class="line-clamp-2 min-h-[2lh] whitespace-pre-line break-words">{{ activeItem.body }}</p>
      </div>
    </div>
  </DropdownMenu>
</template>
