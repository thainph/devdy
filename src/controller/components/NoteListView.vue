<script setup lang="ts">
/**
 * Note list of the phone Controller (spec §2.B2, mockup P22): a filter by last
 * edit (7 days · 30 days · all, with counts, kept on this device), search, a
 * plain-text preview per note and a floating + for a new one (the parent asks
 * for its project first). A tap opens the note's read-only detail. Every
 * project at once, one collapsible group per project, the notes of no project
 * last; collapsed groups are kept on this device.
 *
 * Search runs on the Host (title + content), so the filter goes out as a
 * debounced `filter` event and the matching notes come back in via `notes`.
 * The current filter is a prop so it survives opening a note and coming back.
 */
import { computed, onBeforeUnmount, onMounted, ref, watch } from 'vue'
import { useI18n } from 'vue-i18n'
import { ChevronRight } from 'lucide-vue-next'
import { relativeAge } from '@/lib/itemText'
import { NOTE_AGES, noteAgeCounts, notesIn, type NoteAge } from '@/lib/remoteNotes'
import { noteDisplayTitle, noteListPreview } from '@/lib/remoteTodos'
import { groupByProject } from '@/lib/remoteProjectGroups'
import ControllerErrorBanner from './ControllerErrorBanner.vue'
import ProjectGroupSection from './ProjectGroupSection.vue'
import { useCollapsedGroups } from '../composables/useCollapsedGroups'
import CountFilter, { type CountFilterOption } from './CountFilter.vue'
import { useStoredChoice } from '../composables/useStoredChoice'
import FabButton from './FabButton.vue'
import ListState from './ListState.vue'
import SearchField from './SearchField.vue'
import type { NoteSummary, ProjectInfo } from '../protocol'

const props = defineProps<{
  /** null until the Host answers. */
  notes: NoteSummary[] | null
  /** The last list request failed (refused / no answer). */
  failed?: boolean
  projects: ProjectInfo[]
  /** The search last asked for. */
  query: string
  error: string | null
}>()

const emit = defineEmits<{
  /** Ask the Host for the notes (of every project) matching this search. */
  filter: [query: string]
  open: [note: NoteSummary]
  new: []
  'clear-error': []
}>()

const { t } = useI18n()

const search = ref(props.query)
const age = useStoredChoice<NoteAge>('devdy.controller.notesFilter', NOTE_AGES, 'week')
// "Edited 7 days ago" is measured against now; a list left open drifts a little.
const now = ref(Date.now())
const shown = computed(() => notesIn(props.notes ?? [], age.value, now.value))
const filterOptions = computed<CountFilterOption<NoteAge>[]>(() => {
  const counts = props.notes ? noteAgeCounts(props.notes, now.value) : null
  return NOTE_AGES.map((value) => ({
    value,
    label: t(`controller.notes.filter.${value}`),
    count: counts ? counts[value] : null,
  }))
})
watch(
  () => props.notes,
  () => (now.value = Date.now()),
)

onMounted(() => emit('filter', search.value))

// Typing is debounced so a word costs one round trip, not one per keystroke.
let timer: ReturnType<typeof setTimeout> | null = null
watch(search, (q) => {
  if (timer) clearTimeout(timer)
  timer = setTimeout(() => emit('filter', q), 300)
})
onBeforeUnmount(() => {
  if (timer) clearTimeout(timer)
})

const collapsed = useCollapsedGroups('devdy.controller.notes.collapsed')
const groups = computed(() =>
  groupByProject(shown.value, (note) => note.project_id, props.projects).map((g) => ({
    ...g,
    name: g.kind === 'none' ? t('controller.groups.noProject') : g.label,
  })),
)
const searching = computed(() => search.value.trim().length > 0)
/** The Host sends the start of the body; flatten it for one or two lines. */
function previewOf(note: NoteSummary): string {
  return noteListPreview({ title: note.title, content: note.preview })
}


const emptyText = computed(() => {
  if (searching.value) return t('controller.notes.noResults')
  if (!props.notes?.length) return t('controller.notes.empty')
  return t('controller.notes.emptyFilter')
})
</script>

<template>
  <div class="relative flex h-full min-h-0 flex-col text-foreground">

    <ControllerErrorBanner v-if="error" :message="error" @dismiss="emit('clear-error')" />

    <CountFilter v-model="age" :options="filterOptions" :label="t('controller.notes.filterLabel')" />

    <SearchField
      v-model="search"
      :placeholder="t('controller.notes.searchPlaceholder')"
      :clear-label="t('controller.notes.clearSearch')"
    />

    <main class="flex-1 min-h-0 overflow-auto px-3 pt-1 pb-24">
      <ListState
        :failed="notes === null && failed"
        :loading="notes === null"
        :empty="!shown.length"
        :empty-text="emptyText"
        @retry="emit('filter', search)"
      >
        <ProjectGroupSection
          v-for="g in groups"
          :key="g.key"
          :group-key="g.key"
          :label="g.name"
          :count="g.items.length"
          :special="g.kind !== 'project'"
          :collapsed="collapsed.isCollapsed(g.key)"
          @toggle="collapsed.toggle(g.key)"
        >
          <div class="ui-card overflow-hidden rounded-xl border border-border bg-card divide-y divide-border/60">
            <button
              v-for="note in g.items"
              :key="note.id"
              type="button"
              class="flex min-h-14 w-full items-center gap-2 px-3 py-2.5 text-left hover:bg-accent/50 active:bg-accent transition-colors cursor-pointer"
              @click="emit('open', note)"
            >
              <span class="min-w-0 flex-1">
                <span class="block truncate text-sm font-medium">
                  {{ noteDisplayTitle({ title: note.title, content: note.preview }) || t('controller.notes.untitled') }}
                </span>
                <span v-if="previewOf(note)" class="mt-0.5 block line-clamp-2 text-xs text-muted-foreground">
                  {{ previewOf(note) }}
                </span>
                <span class="mt-0.5 block truncate text-xs text-subtle-foreground">{{ relativeAge(note.updated_at) }}</span>
              </span>
              <ChevronRight class="h-4 w-4 shrink-0 text-subtle-foreground" :stroke-width="2" />
            </button>
          </div>
        </ProjectGroupSection>
      </ListState>
    </main>

    <FabButton
      :label="t('controller.notes.add')"
      @click="emit('new')"
    />
  </div>
</template>
